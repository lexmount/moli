use std::{fmt::Debug, hash::Hash};

use parley::{AlignmentOptions, PositionedLayoutItem, YieldData};
use style::Atom;
use taffy::{
    AbsoluteAxis, AlignContent, AlignContentKeyword, AlignmentSafety, AutoSizeBehavior,
    AvailableSpace, BlockContext, BlockFormattingContext, BlockItemStyle, BoxSizing, CacheTree,
    Clear, CoreStyle, DetailedGridInfo, Dimension, Display, FlexDirection, FlexboxContainerStyle,
    FloatDirection, Layout, LayoutBlockContainer, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, LeafLayoutContext, Line, MaybeMath, MaybeResolve,
    NodeId, Point, ResolveOrZero, RoundTree, RunMode, Size, SizingMode, SizingPurpose, Style,
    TraversePartialTree, TraverseTree, compute_block_layout, compute_cached_layout,
    compute_flexbox_layout, compute_grid_layout, compute_hidden_layout,
    compute_leaf_layout_with_context, compute_root_layout, round_layout,
};

use crate::{
    LAYOUT_SUBPIXELS_PER_CSS_PIXEL, LayoutBoxId, LayoutBoxKind, LayoutCapabilityDiagnostic,
    LayoutError, LayoutWorld, PaintRect, PaintViewport,
    inline::{
        InlineContentWidthsMemo, InlineEdgeContribution, InlineFormattingContext, InlineFragments,
        InlineLinePlacement, InlineMeasurementInputs, InlineNumericInputs, InlineObjectRole,
        break_inline_lines, build_inline_fragments, build_inline_line_placements,
        measure_inline_lines, position_inline_edges, relative_atomic_inset_offset,
        reset_inline_layout_for_probe,
    },
    positioned::{
        FlexCrossAxisStaticContext, HorizontalStaticEdge, PhysicalStaticPosition,
        VerticalStaticEdge, flex_main_axis_static_edge, physical_static_position_from_logical,
        resolve_absolute_axis_margins,
    },
    replaced::{AvailableSpaceMargins, measure_replaced},
    style::{InlineDirection, LayoutStyleView, resolve_stylo_calc_value},
    table::{compute_table_layout, is_table_root, is_table_structural, prepare_tables},
    world::InlineStaticPosition,
};

mod measurement;
pub(crate) mod positioned_scope;
pub(crate) use measurement::CompleteMeasureCache;
use measurement::FullMeasurementTree;

/// Prepared numeric relationships are indexed by the current construction
/// boxes. Scrollbar feedback changes geometry without changing these links.
#[derive(Debug)]
pub(crate) struct NumericTree {
    box_count: usize,
    separate_fixed_viewport: bool,
    positioned_static_sources: Vec<PositionedStaticSource>,
    table_roots: Vec<LayoutBoxId>,
    pub(crate) overflow: Option<Box<crate::overflow::OverflowProjection>>,
    pub(crate) overflow_dirty: std::collections::HashSet<LayoutBoxId>,
}

impl NumericTree {
    pub(crate) fn covers(&self, box_count: usize) -> bool {
        self.box_count == box_count
    }
}

pub(crate) struct PreparedWorldLayout {
    pub(crate) tree: NumericTree,
    pub(crate) reused_tree: bool,
    outside_list_markers: Vec<LayoutBoxId>,
    // Post-layout adapters change box geometry before the next feedback pass.
    numeric_unrounded_layouts: Vec<Layout>,
    numeric_storage_revision: u64,
    post_layout_cache_stores: Vec<LayoutBoxId>,
    feedback_invalidation_marks: Vec<bool>,
    feedback_invalidation_worklist: Vec<LayoutBoxId>,
}

impl PreparedWorldLayout {
    fn restore_numeric_geometry<N>(&mut self, world: &mut LayoutWorld<N>)
    where
        N: Copy + Debug + Eq + Hash,
    {
        if self.numeric_unrounded_layouts.is_empty() {
            return;
        }
        assert_eq!(
            self.numeric_unrounded_layouts.len(),
            world.boxes.len(),
            "numeric feedback must not allocate layout boxes"
        );
        assert_eq!(
            self.numeric_storage_revision,
            world.boxes.storage_revision(),
            "numeric feedback must preserve the working storage order"
        );
        for (layout_box, layout) in world
            .boxes
            .values_mut()
            .zip(self.numeric_unrounded_layouts.iter().copied())
        {
            layout_box.unrounded_layout = layout;
        }
        // The snapshot predates the detached solves for positioned boxes,
        // form control contents and list markers. Their layout cache entries
        // cannot survive rewinding the geometry they produced.
        for id in self.post_layout_cache_stores.drain(..) {
            world.clear_layout_caches(id);
        }
    }

    fn capture_numeric_geometry<N>(&mut self, world: &LayoutWorld<N>)
    where
        N: Copy + Debug + Eq + Hash,
    {
        self.numeric_storage_revision = world.boxes.storage_revision();
        self.numeric_unrounded_layouts.clear();
        self.numeric_unrounded_layouts.extend(
            world
                .boxes
                .values()
                .map(|layout_box| layout_box.unrounded_layout),
        );
    }

    /// Clears only the cache entries on changed boxes and their
    /// numeric ancestors. The reusable mark table makes this proportional to
    /// the affected paths rather than to every box in the document.
    ///
    /// Taffy's next compute still starts at the viewport root, as its public
    /// API requires, but siblings outside these paths retain their cached
    /// `LayoutOutput`. Thus a second scrollbar-feedback iteration is a local
    /// corrective relayout in cost and invalidation scope, not a second full
    /// document layout.
    pub(crate) fn invalidate_cached_layout_paths<N>(
        &mut self,
        world: &mut LayoutWorld<N>,
        changed_boxes: &[LayoutBoxId],
        viewport_changed: bool,
    ) -> usize
    where
        N: Copy + Debug + Eq + Hash,
    {
        assert!(self.feedback_invalidation_worklist.is_empty());
        self.feedback_invalidation_marks
            .resize(world.boxes.len(), false);
        if viewport_changed {
            self.feedback_invalidation_worklist.push(world.root);
        }
        self.feedback_invalidation_worklist
            .extend(changed_boxes.iter().copied());

        let mut invalidated = Vec::new();
        while let Some(id) = self.feedback_invalidation_worklist.pop() {
            let index = world.boxes.index_of(id);
            if std::mem::replace(&mut self.feedback_invalidation_marks[index], true) {
                continue;
            }
            invalidated.push(index);
            world.clear_layout_caches(id);
            if let Some(parent) = world.boxes[id].layout_parent {
                self.feedback_invalidation_worklist.push(parent);
            }
        }
        if viewport_changed || !changed_boxes.is_empty() {
            world.viewport_layout.cache.clear();
            if let Some(layout) = world.fixed_viewport_layout.as_deref_mut() {
                layout.cache.clear();
            }
        }
        for &index in &invalidated {
            self.feedback_invalidation_marks[index] = false;
        }
        invalidated.len()
    }
}

/// Builds the stable numeric tree for all solves of this box tree.
pub(crate) fn prepare_world_layout<N>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    reuse_numeric_layout: bool,
) -> Result<PreparedWorldLayout, LayoutError>
where
    N: Copy + Debug + Eq + Hash,
{
    let separate_fixed_viewport =
        viewport.frame_size() != (viewport.css_width, viewport.css_height);
    let retained_tree = world.numeric_tree.take().filter(|tree| {
        tree.covers(world.boxes.len()) && tree.separate_fixed_viewport == separate_fixed_viewport
    });
    let reused_tree = retained_tree.is_some();
    let preserve_final_layout = reuse_numeric_layout
        && retained_tree
            .as_ref()
            .is_some_and(|tree| tree.overflow.is_some());

    reset_numeric_caches(world, reuse_numeric_layout);
    let mut outside_list_markers = Vec::new();
    for (id, layout_box) in world.boxes.keyed_mut() {
        reset_box_geometry(layout_box, reuse_numeric_layout, preserve_final_layout);
        if layout_box.outside_list_marker {
            outside_list_markers.push(id);
        }
        if !reused_tree {
            layout_box.layout_parent = None;
            layout_box.layout_children.clear();
            layout_box.positioned_containing_block = None;
        }
    }

    let tree = if let Some(tree) = retained_tree {
        tree
    } else {
        world.table_structures.clear();
        world.viewport_layout.children.clear();
        world.fixed_viewport_layout = None;
        let (positioned_static_sources, table_roots) =
            prepare_layout_tree(world, separate_fixed_viewport);
        validate_numeric_depth(world)?;
        NumericTree {
            box_count: world.boxes.len(),
            separate_fixed_viewport,
            positioned_static_sources,
            table_roots,
            overflow: None,
            overflow_dirty: std::collections::HashSet::new(),
        }
    };
    update_viewport_layout_styles(world, viewport);
    prepare_tables(world, &tree.table_roots);
    Ok(PreparedWorldLayout {
        tree,
        reused_tree,
        outside_list_markers,
        numeric_unrounded_layouts: Vec::new(),
        numeric_storage_revision: world.boxes.storage_revision(),
        post_layout_cache_stores: Vec::new(),
        feedback_invalidation_marks: Vec::new(),
        feedback_invalidation_worklist: Vec::new(),
    })
}

fn reset_numeric_caches<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    reuse_numeric_layout: bool,
) {
    world.resolved_grid_tracks.clear();
    world.native_grid_details.clear();
    if !reuse_numeric_layout {
        world.clear_all_layout_caches();
    }
    for viewport in std::iter::once(&mut world.viewport_layout)
        .chain(world.fixed_viewport_layout.as_deref_mut())
    {
        viewport.cache.clear();
        viewport.unrounded_layout = Layout::with_order(0);
    }
}

fn reset_box_geometry<N>(
    layout_box: &mut crate::LayoutBox<N>,
    preserve_unrounded: bool,
    preserve_final: bool,
) {
    if !preserve_unrounded {
        layout_box.unrounded_layout = Layout::with_order(0);
    }
    if !preserve_final {
        layout_box.final_layout = Layout::with_order(0);
    }
    layout_box.inline_static_position = None;
}

/// Discard the first solve's numeric results while keeping its prepared inputs,
/// including the half-width layout borders already resolved for tables.
pub(crate) fn reset_full_numeric_layout<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>) {
    reset_numeric_caches(world, false);
    for layout_box in world.boxes.values_mut() {
        reset_box_geometry(layout_box, false, false);
        if let Some(inline) = &mut layout_box.inline_layout {
            inline.prepare_for_retention(false);
            inline.content_widths = InlineContentWidthsMemo::default();
        }
    }
}

fn validate_numeric_depth<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
) -> Result<(), LayoutError> {
    // Numeric parents can differ from construction parents. Check the links
    // Taffy will recurse through once, when they are first prepared.
    let mut stack: Vec<_> = std::iter::once(&world.viewport_layout)
        .chain(world.fixed_viewport_layout.as_deref())
        .flat_map(|viewport| viewport.children.iter().map(|&child| (child, 1)))
        .collect();
    while let Some((id, depth)) = stack.pop() {
        crate::error::check_layout_depth(depth)?;
        stack.extend(
            world.boxes[id]
                .layout_children
                .iter()
                .map(|&child| (child, depth + 1)),
        );
    }
    Ok(())
}

fn update_viewport_layout_styles<N>(world: &mut LayoutWorld<N>, viewport: PaintViewport)
where
    N: Copy + Debug + Eq + Hash,
{
    world.viewport_layout.style = viewport_layout_style(
        (viewport.css_width, viewport.css_height),
        world.viewport_scroll_policy.scrollbar_layout_insets(),
    );
    if let Some(layout) = world.fixed_viewport_layout.as_deref_mut() {
        layout.style = viewport_layout_style(viewport.frame_size(), taffy::Rect::ZERO);
    }
}

fn viewport_layout_style((width, height): (u32, u32), insets: taffy::Rect<f32>) -> Style<Atom> {
    let size = Size {
        width: Dimension::length(width as f32),
        height: Dimension::length(height as f32),
    };
    Style {
        display: Display::Block,
        box_sizing: BoxSizing::BorderBox,
        size,
        min_size: size.map(Into::into),
        max_size: size.map(Into::into),
        // A non-painted border keeps both in-flow and positioned boxes inside
        // the scrollbar gutters. Positioned boxes include padding in their
        // containing block, so padding would extend them under the bars.
        border: taffy::Rect {
            left: taffy::LengthPercentage::length(insets.left),
            right: taffy::LengthPercentage::length(insets.right),
            top: taffy::LengthPercentage::length(insets.top),
            bottom: taffy::LengthPercentage::length(insets.bottom),
        },
        ..Style::default()
    }
}

/// Computes one numeric scrollbar-feedback iteration over the prepared tree.
///
/// Post-layout adapters mutate `unrounded_layout`. Before another iteration,
/// restore the Taffy-owned geometry captured immediately after the preceding
/// root computation and invalidate layouts computed by later adapters.
/// Cache-hit subtrees then retain valid local geometry, while invalidated
/// ancestors can safely reposition them.
pub(crate) fn compute_prepared_world_layout<N>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    prepared: &mut PreparedWorldLayout,
) -> Vec<LayoutBoxId>
where
    N: Copy + Debug + Eq + Hash,
{
    prepared.restore_numeric_geometry(world);
    world.begin_numeric_layout_tracking();
    compute_numeric_layout(world, viewport);
    if !world.environment.scrollbars_hidden {
        prepared.capture_numeric_geometry(world);
        world.post_layout_cache_stores =
            Some(std::mem::take(&mut prepared.post_layout_cache_stores));
    }
    finish_numeric_layout(world, viewport, prepared);
    if let Some(stores) = world.post_layout_cache_stores.take() {
        prepared.post_layout_cache_stores = stores;
    }
    world.finish_numeric_layout_tracking()
}

pub(crate) fn compute_full_numeric_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    prepared: &PreparedWorldLayout,
) {
    compute_numeric_layout(world, viewport);
    finish_numeric_layout(world, viewport, prepared);
}

fn compute_numeric_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
) {
    update_viewport_layout_styles(world, viewport);

    let root = world.viewport_taffy_node();
    compute_root_layout(
        world,
        root,
        Size {
            width: AvailableSpace::Definite(viewport.css_width as f32),
            height: AvailableSpace::Definite(viewport.css_height as f32),
        },
    );
    let fixed_root = world
        .fixed_viewport_layout
        .is_some()
        .then(|| world.fixed_viewport_taffy_node());
    if let Some(fixed_root) = fixed_root {
        let (width, height) = viewport.frame_size();
        compute_root_layout(
            world,
            fixed_root,
            Size {
                width: AvailableSpace::Definite(width as f32),
                height: AvailableSpace::Definite(height as f32),
            },
        );
    }
}

fn finish_numeric_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    prepared: &PreparedWorldLayout,
) {
    physicalize_vertical_block_flow(world);
    finish_positioned_static_layout(world, viewport, &prepared.tree.positioned_static_sources);
    finish_inline_positioned_layout(world, viewport, None);
    finish_form_control_contents(world);
    finish_outside_list_markers(world, &prepared.outside_list_markers);
    let root = world.viewport_taffy_node();
    round_layout_to_css_subpixels(world, root);
    if world.fixed_viewport_layout.is_some() {
        let fixed_root = world.fixed_viewport_taffy_node();
        round_layout_to_css_subpixels(world, fixed_root);
    }
    // Outside markers deliberately are not numeric children of the list item,
    // otherwise Taffy would allocate them a normal-flow row. Round each
    // detached numeric root explicitly so paint consumes the geometry written
    // by `finish_outside_list_markers` rather than its zeroed final layout.
    for &marker in &prepared.outside_list_markers {
        round_layout_to_css_subpixels(world, marker.to_taffy());
    }
}

/// Converts Taffy's horizontal block anchors into the physical edges used by
/// a vertical writing mode.
///
/// Taffy's block algorithm produces physical sizes, margins and relative
/// insets, but it still chooses the x anchor from CSS `direction`: left for LTR and
/// right for RTL. In a vertical formatting context, direction controls the
/// vertical inline axis instead; block-start is always left for `vertical-lr`
/// and right for `vertical-rl`. RTL also anchors the inline axis at the bottom.
///
/// Apply this adapter immediately after numeric layout so positioned, sticky,
/// scroll-overflow, CSSOM and paint all observe the same real box coordinates.
/// The preserved delta carries any physical relative inset through unchanged.
fn physicalize_vertical_block_flow<N>(world: &mut LayoutWorld<N>)
where
    N: Copy + Debug + Eq + Hash,
{
    let mut adjusted_locations = Vec::new();

    for (parent, parent_box) in world.boxes.keyed() {
        let Some(block_start_is_right) = parent_box.style.vertical_block_start_is_right() else {
            continue;
        };
        if !original_parent_uses_block_layout(world, parent) {
            continue;
        }

        let parent_layout = parent_box.unrounded_layout;
        let scrollbar = world.get_scrollbar_insets(parent.to_taffy());
        let content_left = parent_layout.border.left + parent_layout.padding.left + scrollbar.left;
        let content_right = parent_layout.size.width
            - parent_layout.border.right
            - parent_layout.padding.right
            - scrollbar.right;
        let content_top = parent_layout.border.top + parent_layout.padding.top + scrollbar.top;
        let content_bottom = parent_layout.size.height
            - parent_layout.border.bottom
            - parent_layout.padding.bottom
            - scrollbar.bottom;
        let direction = parent_box.style.direction();
        let taffy_anchored_right = parent_box.style.numeric().direction() == taffy::Direction::Rtl;

        for &child in &parent_box.layout_children {
            let child_box = &world.boxes[child];
            if child_box.style.is_absolute_positioned()
                || child_box.style.is_fixed_positioned()
                || box_is_effectively_floated(world, child)
            {
                continue;
            }

            let layout = child_box.unrounded_layout;
            let left_anchor = content_left + layout.margin.left;
            let right_anchor = content_right - layout.size.width - layout.margin.right;
            let taffy_anchor = if taffy_anchored_right {
                right_anchor
            } else {
                left_anchor
            };
            let physical_anchor = if block_start_is_right {
                right_anchor
            } else {
                left_anchor
            };
            let y = if direction == InlineDirection::Rtl {
                let relative_y = if child_box.style.position() == crate::LayoutPosition::Relative {
                    relative_atomic_inset_offset(
                        child_box.style.numeric().inset(),
                        Size {
                            width: content_right - content_left,
                            height: content_bottom - content_top,
                        },
                        direction,
                    )
                    .y
                } else {
                    0.0
                };
                // Mirror the normal-flow inline anchor, while physical top /
                // bottom margins and relative insets retain their own edges.
                content_top + content_bottom + layout.margin.top
                    - layout.margin.bottom
                    - layout.location.y
                    - layout.size.height
                    + 2.0 * relative_y
            } else {
                layout.location.y
            };
            adjusted_locations.push((
                child,
                Point {
                    x: physical_anchor + (layout.location.x - taffy_anchor),
                    y,
                },
            ));
        }
    }

    for (child, location) in adjusted_locations {
        world.boxes[child].unrounded_layout.location = location;
    }
}

/// Quantize final browser geometry without teaching Taffy about CSS layout
/// units. Taffy's public rounding pass operates on an abstract integer grid;
/// this adapter presents one CSS pixel as 64 such units and converts the
/// result back at the ownership boundary.
fn round_layout_to_css_subpixels(tree: &mut impl RoundTree, root: NodeId) {
    let mut scaled = CssSubpixelRoundTree { tree };
    round_layout(&mut scaled, root);
}

struct CssSubpixelRoundTree<'a, Tree>
where
    Tree: RoundTree + ?Sized,
{
    tree: &'a mut Tree,
}

impl<Tree> TraversePartialTree for CssSubpixelRoundTree<'_, Tree>
where
    Tree: RoundTree + ?Sized,
{
    type ChildIter<'a>
        = Tree::ChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        self.tree.child_ids(parent_node_id)
    }

    fn child_count(&self, parent_node_id: NodeId) -> usize {
        self.tree.child_count(parent_node_id)
    }

    fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
        self.tree.get_child_id(parent_node_id, child_index)
    }
}

impl<Tree> TraverseTree for CssSubpixelRoundTree<'_, Tree> where Tree: RoundTree + ?Sized {}

impl<Tree> RoundTree for CssSubpixelRoundTree<'_, Tree>
where
    Tree: RoundTree + ?Sized,
{
    fn is_out_of_flow(&self, node: NodeId) -> bool {
        self.tree.is_out_of_flow(node)
    }
    fn hoisted_child_count(&self, node: NodeId) -> usize {
        self.tree.hoisted_child_count(node)
    }
    fn get_hoisted_child_id(&self, node: NodeId, index: usize) -> NodeId {
        self.tree.get_hoisted_child_id(node, index)
    }

    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        scale_layout(
            self.tree.get_unrounded_layout(node_id),
            LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
        )
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        let css_layout = scale_layout(*layout, 1.0 / LAYOUT_SUBPIXELS_PER_CSS_PIXEL);
        self.tree.set_final_layout(node_id, &css_layout);
    }
}

fn scale_layout(layout: Layout, factor: f32) -> Layout {
    Layout {
        location: layout.location.map(|value| value * factor),
        size: layout.size.map(|value| value * factor),
        scrollable_overflow_rect: layout.scrollable_overflow_rect.map(|value| value * factor),
        scrollbar_size: layout.scrollbar_size.map(|value| value * factor),
        border: layout.border.map(|value| value * factor),
        padding: layout.padding.map(|value| value * factor),
        margin: layout.margin.map(|value| value * factor),
        ..layout
    }
}

fn prepare_layout_tree<N>(
    world: &mut LayoutWorld<N>,
    separate_fixed_viewport: bool,
) -> (Vec<PositionedStaticSource>, Vec<LayoutBoxId>)
where
    N: Copy + Debug + Eq + Hash,
{
    let mut positioned_static_sources = Vec::new();
    let mut tables = Vec::new();
    let mut table_children = Vec::new();
    let root = world.root;
    world.viewport_layout.children.push(root);
    if is_table_root(world.boxes[root].kind) {
        tables.push(root);
    }

    let mut stack = world.boxes[root]
        .children
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    while let Some(id) = stack.pop() {
        stack.extend(world.boxes[id].children.iter().rev().copied());
        let layout_box = &world.boxes[id];
        let original_parent = layout_box
            .parent
            .expect("every non-root layout box has a box-tree parent");
        if is_table_root(layout_box.kind) {
            tables.push(id);
        }
        // Table groups, rows and columns have already been normalized in
        // the box tree. The parent was visited first, so a structural part's
        // numeric parent already identifies its table. Cells and captions
        // stop that inheritance, including when they contain another table.
        let table = if layout_box.kind.is_internal_table_box()
            || layout_box.kind == LayoutBoxKind::TableCaption
        {
            let parent = &world.boxes[original_parent];
            if is_table_root(parent.kind) {
                Some(original_parent)
            } else if is_table_structural(parent.kind) {
                parent
                    .layout_parent
                    .filter(|parent| is_table_root(world.boxes[*parent].kind))
            } else {
                None
            }
        } else {
            None
        };
        let inline_owner = layout_box.inline_context_owner;
        let is_flattened = layout_box.inline_flattened;
        let is_fixed = layout_box.style.is_fixed_positioned();
        let is_positioned = layout_box.style.is_absolute_positioned() || is_fixed;
        let positioned_containing_block = if is_fixed {
            nearest_fixed_containing_block(world, Some(original_parent))
        } else if world.boxes[id].style.is_absolute_positioned() {
            nearest_positioned_ancestor(world, Some(original_parent))
        } else {
            None
        };
        let layout_parent = if world.boxes[id].outside_list_marker {
            nearest_list_item_ancestor(world, Some(original_parent))
        } else if inline_owner.is_some() && (is_flattened || !is_positioned) {
            // Floats leave normal flow, but their placement and final rounding
            // are still owned by the IFC that consumed their inline item. Only
            // absolute/fixed descendants bypass that owner for a containing
            // block selected from the construction tree.
            inline_owner
        } else if is_positioned {
            positioned_containing_block.and_then(|containing_block| {
                let containing_box = &world.boxes[containing_block];
                containing_box
                    .inline_flattened
                    .then_some(containing_box.inline_context_owner)
                    .flatten()
                    .or(Some(containing_block))
            })
        } else {
            Some(original_parent)
        };
        let needs_static_position = is_positioned
            && layout_parent != Some(original_parent)
            && world.boxes[id].style.has_auto_inset_axis()
            && inline_owner.is_none();
        if needs_static_position {
            if world.boxes[original_parent]
                .style
                .display()
                .is_flex_container()
            {
                positioned_static_sources.push(PositionedStaticSource::FlexContainer {
                    child: id,
                    container: original_parent,
                });
            } else if original_parent_uses_block_layout(world, original_parent) {
                let placeholder_style = world.boxes[id].style.positioned_static_placeholder();
                let mut placeholder = LayoutWorld::new_box(
                    None,
                    None,
                    None,
                    format!(
                        "positioned-static-placeholder({})",
                        world.boxes[id].source_label
                    ),
                    None,
                    None,
                    None,
                    LayoutBoxKind::PrincipalBlock,
                    placeholder_style,
                    None,
                );
                placeholder.capability_diagnostics.clear();
                placeholder.layout_parent = Some(original_parent);
                let placeholder = world.allocate(placeholder);
                if accepts_numeric_children(world, original_parent) {
                    world.boxes[original_parent]
                        .layout_children
                        .push(placeholder);
                }
                positioned_static_sources.push(PositionedStaticSource::BlockPlaceholder {
                    child: id,
                    placeholder,
                    container: original_parent,
                });
            } else {
                push_layout_diagnostic(
                    world,
                    id,
                    LayoutCapabilityDiagnostic::PositionedStaticPositionDeferred,
                );
            }
        }
        world.boxes[id].positioned_containing_block = positioned_containing_block;
        world.boxes[id].layout_parent = table.or(layout_parent);
        if let Some(table) = table {
            table_children.push((table, id));
        }
        // Text, line breaks and structural inline boxes are represented by the
        // owner's single Parley item stream. Atomic inline boxes remain real
        // Taffy children so they can be measured before line breaking.
        // Outside markers need the list item as their coordinate parent, but
        // they are not normal-flow numeric children: including one here
        // would give it a block row and increase the list item's height
        // before the dedicated marker placement pass moves it into the
        // marker gutter.
        if !is_flattened && !world.boxes[id].outside_list_marker {
            if let Some(parent) = layout_parent {
                if table.is_some() || !accepts_numeric_children(world, parent) {
                    continue;
                }
                world.boxes[parent].layout_children.push(id);
            } else if is_fixed && separate_fixed_viewport {
                world
                    .fixed_viewport_layout
                    .get_or_insert_with(Default::default)
                    .children
                    .push(id);
            } else {
                world.viewport_layout.children.push(id);
            }
        }
    }

    // Apply CSS order to the numeric flex and grid children. A stable sort
    // preserves document order for equal order values.
    for parent_index in 0..world.boxes.len() {
        let display = world.boxes[parent_index].style.display();
        if !display.is_flex_container() && !display.is_grid_container() {
            continue;
        }
        let mut children = std::mem::take(&mut world.boxes[parent_index].layout_children);
        children.sort_by_key(|child| world.boxes[*child].style.order());
        world.boxes[parent_index].layout_children = children;
    }
    // The table adapter consumes parts in box-tree order after the wrapper's
    // ordinary numeric children (for example its positioned descendants).
    for (table, child) in table_children {
        world.boxes[table].layout_children.push(child);
    }
    (positioned_static_sources, tables)
}

/// Compares the roles used by numeric tree preparation for an in-place
/// replacement. Equal roles allow the existing links to keep their IDs.
pub(crate) fn same_numeric_box_role<N>(
    old: &crate::LayoutBox<N>,
    replacement: &crate::LayoutBox<N>,
    is_document_element: bool,
) -> bool {
    let fixed_containing_block = |layout_box: &crate::LayoutBox<N>| {
        layout_box.style.establishes_fixed_containing_block(
            is_document_element,
            layout_box.is_css_box(),
            layout_box.is_eligible_for_paint_or_layout_containment(),
        )
    };
    let positioned_containing_block = |layout_box: &crate::LayoutBox<N>| {
        layout_box.style.establishes_positioned_containing_block(
            is_document_element,
            layout_box.is_css_box(),
            layout_box.is_eligible_for_paint_or_layout_containment(),
        )
    };

    old.kind == replacement.kind
        && old.style.display() == replacement.style.display()
        && old.style.position() == replacement.style.position()
        && old.style.order() == replacement.style.order()
        && old.style.is_floated() == replacement.style.is_floated()
        && old.outside_list_marker == replacement.outside_list_marker
        && (!old.style.is_out_of_flow()
            || old.style.has_auto_inset_axis() == replacement.style.has_auto_inset_axis())
        && fixed_containing_block(old) == fixed_containing_block(replacement)
        && positioned_containing_block(old) == positioned_containing_block(replacement)
        && (!old.kind.is_internal_table_box()
            || old.element_semantics == replacement.element_semantics)
}

fn accepts_numeric_children<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    let parent = &world.boxes[id];
    !(is_table_structural(parent.kind)
        && parent
            .layout_parent
            .is_some_and(|table| is_table_root(world.boxes[table].kind)))
}

fn original_parent_uses_block_layout<N>(world: &LayoutWorld<N>, parent: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    let parent = &world.boxes[parent];
    !parent.inline_formatting_context
        && !parent.style.display().is_flex_container()
        && !parent.style.display().is_grid_container()
        && !matches!(
            parent.kind,
            LayoutBoxKind::TableWrapper
                | LayoutBoxKind::InlineTableWrapper
                | LayoutBoxKind::AnonymousTableWrapper
        )
}

fn box_is_effectively_floated<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &world.boxes[id];
    if !layout_box.style.is_floated()
        || layout_box.style.is_absolute_positioned()
        || layout_box.style.is_fixed_positioned()
    {
        return false;
    }

    layout_box.layout_parent.is_some_and(|parent| {
        let parent_display = world.boxes[parent].style.display();
        !parent_display.is_flex_container() && !parent_display.is_grid_container()
    })
}

fn nearest_list_item_ancestor<N>(
    world: &LayoutWorld<N>,
    mut candidate: Option<LayoutBoxId>,
) -> Option<LayoutBoxId>
where
    N: Copy + Debug + Eq + Hash,
{
    while let Some(id) = candidate {
        if world.boxes[id].style.display().is_list_item() {
            return Some(id);
        }
        candidate = world.boxes[id].parent;
    }
    None
}

fn finish_outside_list_markers<N>(world: &mut LayoutWorld<N>, markers: &[LayoutBoxId])
where
    N: Copy + Debug + Eq + Hash,
{
    for &marker in markers {
        let Some(item) = world.boxes[marker].layout_parent else {
            continue;
        };
        let item_layout = world.boxes[item].unrounded_layout;
        let parent_writing_mode = world.boxes[item].style.writing_mode();
        let parent_width = (item_layout.size.width
            - item_layout.border.left
            - item_layout.border.right
            - item_layout.padding.left
            - item_layout.padding.right)
            .max(0.0);
        let inputs = LayoutInput {
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: Some(parent_width),
                height: None,
            },
            parent_writing_mode,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            sizing_mode: SizingMode::InherentSize,
            sizing_purpose: SizingPurpose::Layout,
            run_mode: RunMode::PerformLayout,
            axis: taffy::RequestedAxis::Both,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let output = world.compute_child_layout(marker.to_taffy(), inputs);
        let marker_style = &world.boxes[marker].style;
        let marker_margin = marker_style
            .numeric()
            .margin()
            .resolve_or_zero(Some(parent_width), resolve_stylo_calc_value);
        let gap = marker_style.font_size() * 0.5;
        let direction = world.boxes[item].style.direction();
        let x = match direction {
            InlineDirection::Ltr => {
                item_layout.border.left + item_layout.padding.left
                    - output.size.width
                    - marker_margin.right
                    - gap
            }
            InlineDirection::Rtl => {
                item_layout.size.width - item_layout.border.right - item_layout.padding.right
                    + marker_margin.left
                    + gap
            }
        };
        let item_baseline = world.boxes[item]
            .inline_layout
            .as_ref()
            .and_then(|context| context.line_placements.first())
            .map(|line| item_layout.border.top + item_layout.padding.top + line.baseline);
        let marker_baseline = world.boxes[marker]
            .inline_layout
            .as_ref()
            .and_then(|context| context.line_placements.first())
            .map(|line| line.baseline)
            .unwrap_or(output.size.height);
        let y = item_baseline
            .map(|baseline| baseline - marker_baseline)
            .unwrap_or(item_layout.border.top + item_layout.padding.top);
        world.set_inline_child_layout(
            marker,
            Point { x, y },
            &output,
            world.boxes.index_of(marker),
            Some(parent_width),
        );
    }
}

fn finish_form_control_contents<N>(world: &mut LayoutWorld<N>)
where
    N: Copy + Debug + Eq + Hash,
{
    let contents = world
        .boxes
        .values()
        .flat_map(|layout_box| layout_box.children.iter().copied().enumerate())
        .filter(|(_, id)| {
            world.boxes[*id].anonymous_reason
                == Some(crate::LayoutAnonymousReason::FormControlContent)
                && world.boxes[*id].kind == LayoutBoxKind::AnonymousBlock
        })
        .collect::<Vec<_>>();
    for (row, content) in contents {
        let Some(control) = world.boxes[content].layout_parent else {
            continue;
        };
        let control_layout = world.boxes[control].unrounded_layout;
        let parent_writing_mode = world.boxes[control].style.writing_mode();
        let listbox = world.boxes[control]
            .element_semantics
            .as_ref()
            .is_some_and(crate::LayoutElementSemantics::is_select_listbox);
        let inline_padding = if listbox { 2.0 } else { 0.0 };
        let content_width = (control_layout.size.width
            - control_layout.border.left
            - control_layout.border.right
            - control_layout.padding.left
            - control_layout.padding.right
            - 2.0 * inline_padding)
            .max(0.0);
        let inputs = LayoutInput {
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: Some(content_width),
                height: None,
            },
            parent_writing_mode,
            available_space: Size {
                width: AvailableSpace::Definite(content_width),
                height: AvailableSpace::MaxContent,
            },
            sizing_mode: SizingMode::InherentSize,
            sizing_purpose: SizingPurpose::Layout,
            run_mode: RunMode::PerformLayout,
            axis: taffy::RequestedAxis::Both,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let output = world.compute_child_layout(content.to_taffy(), inputs);
        let x = control_layout.border.left + control_layout.padding.left + inline_padding;
        let y = if listbox {
            let style = &world.boxes[control].style;
            control_layout.border.top
                + control_layout.padding.top
                + row as f32
                    * crate::form::select_row_height(style.font_size(), style.line_height())
        } else {
            ((control_layout.size.height - output.size.height) * 0.5)
                .max(control_layout.border.top + control_layout.padding.top)
        };
        world.set_inline_child_layout(
            content,
            Point { x, y },
            &output,
            world.boxes.index_of(content),
            Some(content_width),
        );
    }
}

fn push_layout_diagnostic<N>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    diagnostic: LayoutCapabilityDiagnostic,
) where
    N: Copy + Debug + Eq + Hash,
{
    let diagnostics = &mut world.boxes[id].capability_diagnostics;
    if !diagnostics.contains(&diagnostic) {
        diagnostics.push(diagnostic);
    }
}

fn nearest_positioned_ancestor<N>(
    world: &LayoutWorld<N>,
    mut candidate: Option<LayoutBoxId>,
) -> Option<LayoutBoxId>
where
    N: Copy + Debug + Eq + Hash,
{
    while let Some(id) = candidate {
        if world.establishes_positioned_containing_block(id) {
            return Some(id);
        }
        candidate = world.boxes[id].structural_parent;
    }
    None
}

fn nearest_fixed_containing_block<N>(
    world: &LayoutWorld<N>,
    mut candidate: Option<LayoutBoxId>,
) -> Option<LayoutBoxId>
where
    N: Copy + Debug + Eq + Hash,
{
    while let Some(id) = candidate {
        if world.establishes_fixed_containing_block(id) {
            return Some(id);
        }
        candidate = world.boxes[id].structural_parent;
    }
    None
}

#[derive(Clone, Copy, Debug)]
struct PositionedContainingArea {
    origin: Point<f32>,
    size: Size<f32>,
    direction: taffy::Direction,
    writing_mode: taffy::WritingMode,
    requires_inline_layout: bool,
}

#[derive(Clone, Copy, Debug)]
enum PositionedStaticSource {
    /// A block formatting context computes the hypothetical position through
    /// a zero-sized out-of-flow probe in the original formatting parent.
    BlockPlaceholder {
        child: LayoutBoxId,
        placeholder: LayoutBoxId,
        container: LayoutBoxId,
    },
    /// Flex alignment contributes a static-position point and edge pair even
    /// when the flex container is not the child's absolute containing block.
    FlexContainer {
        child: LayoutBoxId,
        container: LayoutBoxId,
    },
}

/// Resolves static-position contributions after the normal-flow formatting
/// parents have their final numeric geometry. The real positioned box remains
/// attached to its CSS containing block throughout numeric layout.
fn finish_positioned_static_layout<N>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    sources: &[PositionedStaticSource],
) where
    N: Copy + Debug + Eq + Hash,
{
    for source in sources {
        let (child, static_global) = match *source {
            PositionedStaticSource::BlockPlaceholder {
                child,
                placeholder,
                container,
            } => (child, block_static_position(world, placeholder, container)),
            PositionedStaticSource::FlexContainer { child, container } => {
                (child, flex_static_position(world, child, container))
            }
        };
        let area = positioned_containing_area(world, child, viewport);
        let static_in_area = static_global.relative_to(area.origin);
        let numeric_parent_origin = world.boxes[child]
            .layout_parent
            .map(|parent| unrounded_global_origin(world, parent))
            .unwrap_or(Point::ZERO);
        apply_static_position(world, child, area, static_in_area, numeric_parent_origin);
    }
}

fn block_static_position<N>(
    world: &LayoutWorld<N>,
    placeholder: LayoutBoxId,
    container: LayoutBoxId,
) -> PhysicalStaticPosition
where
    N: Copy + Debug + Eq + Hash,
{
    let placeholder_layout = world.boxes[placeholder].unrounded_layout;
    let container_origin = unrounded_global_origin(world, container);
    let is_rtl = world.boxes[container].style.numeric().direction() == taffy::Direction::Rtl;
    let (x, horizontal_edge) = if is_rtl {
        (
            placeholder_layout.location.x
                + placeholder_layout.size.width
                + placeholder_layout.margin.right,
            HorizontalStaticEdge::Right,
        )
    } else {
        (
            placeholder_layout.location.x - placeholder_layout.margin.left,
            HorizontalStaticEdge::Left,
        )
    };
    PhysicalStaticPosition::new(
        Point {
            x: container_origin.x + x,
            y: container_origin.y + placeholder_layout.location.y - placeholder_layout.margin.top,
        },
        horizontal_edge,
        VerticalStaticEdge::Top,
    )
}

fn flex_static_position<N>(
    world: &LayoutWorld<N>,
    child: LayoutBoxId,
    container: LayoutBoxId,
) -> PhysicalStaticPosition
where
    N: Copy + Debug + Eq + Hash,
{
    let container_box = &world.boxes[container];
    let child_box = &world.boxes[child];
    let container_layout = container_box.unrounded_layout;
    let scrollbar = world.get_scrollbar_insets(container.to_taffy());
    let container_origin = unrounded_global_origin(world, container);
    let content_origin = Point {
        x: container_origin.x
            + container_layout.border.left
            + scrollbar.left
            + container_layout.padding.left,
        y: container_origin.y
            + container_layout.border.top
            + scrollbar.top
            + container_layout.padding.top,
    };
    let content_size = Size {
        width: (container_layout.size.width
            - container_layout.border.left
            - container_layout.border.right
            - scrollbar.left
            - scrollbar.right
            - container_layout.padding.left
            - container_layout.padding.right)
            .max(0.0),
        height: (container_layout.size.height
            - container_layout.border.top
            - container_layout.border.bottom
            - scrollbar.top
            - scrollbar.bottom
            - container_layout.padding.top
            - container_layout.padding.bottom)
            .max(0.0),
    };
    let flex_direction = container_box.style.numeric().flex_direction();
    let is_column = matches!(
        flex_direction,
        FlexDirection::Column | FlexDirection::ColumnReverse
    );
    let is_reverse = matches!(
        flex_direction,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    );
    let container_writing_mode = container_box.style.writing_mode();
    let physical_cross_axis = if is_column {
        container_writing_mode.inline_axis()
    } else {
        container_writing_mode.block_axis()
    };
    let child_layout = child_box.unrounded_layout;
    let child_cross_margin_size = match physical_cross_axis {
        AbsoluteAxis::Horizontal => child_layout.margin.left + child_layout.margin.right,
        AbsoluteAxis::Vertical => child_layout.margin.top + child_layout.margin.bottom,
    };
    let cross_overflows = child_layout.size.get_abs(physical_cross_axis) + child_cross_margin_size
        > content_size.get_abs(physical_cross_axis);
    let main_edge = flex_main_axis_static_edge(
        Some(container_box.style.numeric().justify_content()),
        is_reverse,
    );
    let cross_edge = FlexCrossAxisStaticContext {
        align_self: child_box.style.numeric().align_self(),
        align_items: Some(container_box.style.numeric().align_items()),
        flex_wrap: container_box.style.numeric().flex_wrap(),
        child_writing_mode: child_box.style.writing_mode(),
        child_direction: child_box.style.numeric().direction(),
        container_writing_mode,
        container_direction: container_box.style.numeric().direction(),
        physical_axis: physical_cross_axis,
        overflows: cross_overflows,
    }
    .resolve();
    let (inline_edge, block_edge) = if is_column {
        (cross_edge, main_edge)
    } else {
        (main_edge, cross_edge)
    };
    physical_static_position_from_logical(
        content_origin,
        content_size,
        container_writing_mode,
        container_box.style.numeric().direction(),
        inline_edge,
        block_edge,
    )
}

/// Completes positioned descendants whose hypothetical position came from an
/// IFC. Taffy can size ordinary absolute children itself, but an IFC is a leaf
/// in the numeric tree and a flattened positioned inline is not a numeric node
/// at all. Parley's zero-sized out-of-flow placeholder is therefore the sole
/// owner of the static position for these cases.
fn finish_inline_positioned_layout<N>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
    scope: Option<LayoutBoxId>,
) where
    N: Copy + Debug + Eq + Hash,
{
    let mut pending = Vec::new();
    if let Some(scope) = scope {
        // A scoped pass retains the root's accepted placement.
        pending.extend(world.boxes[scope].children.iter().rev().copied());
    } else if world
        .boxes
        .values()
        .any(|layout_box| layout_box.inline_static_position.is_some())
    {
        pending.push(world.root);
    }
    // Placing an out-of-flow parent may establish the static positions of
    // its descendants. Visit each parent before checking its children.
    while let Some(child) = pending.pop() {
        let layout_box = &world.boxes[child];
        pending.extend(layout_box.children.iter().rev().copied());
        let Some(static_position) = layout_box.inline_static_position else {
            continue;
        };
        let area = positioned_containing_area(world, child, viewport);
        let owner_origin = unrounded_global_origin(world, static_position.owner);
        let static_global = Point {
            x: owner_origin.x + static_position.point.x,
            y: owner_origin.y + static_position.point.y,
        };
        let static_in_area = Point {
            x: static_global.x - area.origin.x,
            y: static_global.y - area.origin.y,
        };
        let numeric_parent_origin = world.boxes[child]
            .layout_parent
            .map(|parent| unrounded_global_origin(world, parent))
            .unwrap_or(Point::ZERO);

        if area.requires_inline_layout {
            layout_inline_absolute_child(
                world,
                child,
                area,
                static_in_area,
                static_position.inline_level,
                numeric_parent_origin,
            );
        } else {
            apply_static_position(
                world,
                child,
                area,
                PhysicalStaticPosition::new(
                    static_in_area,
                    if area.direction == taffy::Direction::Rtl && static_position.inline_level {
                        HorizontalStaticEdge::Right
                    } else {
                        HorizontalStaticEdge::Left
                    },
                    VerticalStaticEdge::Top,
                ),
                numeric_parent_origin,
            );
        }
    }
}

fn positioned_containing_area<N>(
    world: &LayoutWorld<N>,
    child: LayoutBoxId,
    viewport: PaintViewport,
) -> PositionedContainingArea
where
    N: Copy + Debug + Eq + Hash,
{
    let Some(containing_block) = world.boxes[child].positioned_containing_block else {
        let (width, height) = if world.boxes[child].style.is_fixed_positioned() {
            viewport.frame_size()
        } else {
            (viewport.css_width, viewport.css_height)
        };
        return PositionedContainingArea {
            origin: Point::ZERO,
            size: Size {
                width: width as f32,
                height: height as f32,
            },
            direction: world.boxes[world.root].style.numeric().direction(),
            writing_mode: world.boxes[world.root].style.writing_mode(),
            requires_inline_layout: false,
        };
    };
    let containing_box = &world.boxes[containing_block];
    if containing_box.inline_flattened
        && let Some(owner) = containing_box.inline_context_owner
        && let Some(rect) = inline_box_containing_rect(world, owner, containing_block)
    {
        let owner_box = &world.boxes[owner];
        let owner_layout = owner_box.unrounded_layout;
        let owner_origin = unrounded_global_origin(world, owner);
        return PositionedContainingArea {
            origin: Point {
                x: owner_origin.x + owner_layout.border.left + owner_layout.padding.left + rect.x,
                y: owner_origin.y + owner_layout.border.top + owner_layout.padding.top + rect.y,
            },
            size: Size {
                width: rect.width,
                height: rect.height,
            },
            direction: containing_box.style.numeric().direction(),
            writing_mode: containing_box.style.writing_mode(),
            requires_inline_layout: true,
        };
    }

    let layout = containing_box.unrounded_layout;
    let origin = unrounded_global_origin(world, containing_block);
    let padding_box_size = Size {
        width: (layout.size.width - layout.border.left - layout.border.right).max(0.0),
        height: (layout.size.height - layout.border.top - layout.border.bottom).max(0.0),
    };
    PositionedContainingArea {
        origin: Point {
            x: origin.x + layout.border.left,
            y: origin.y + layout.border.top,
        },
        size: padding_box_size,
        direction: containing_box.style.numeric().direction(),
        writing_mode: containing_box.style.writing_mode(),
        requires_inline_layout: containing_box.inline_formatting_context,
    }
}

fn inline_box_containing_rect<N>(
    world: &LayoutWorld<N>,
    owner: LayoutBoxId,
    containing_block: LayoutBoxId,
) -> Option<PaintRect>
where
    N: Copy + Debug + Eq + Hash,
{
    let context = world.boxes[owner].inline_layout.as_ref()?;
    context
        .fragments
        .boxes
        .iter()
        .filter(|fragment| fragment.box_id == containing_block)
        .map(|fragment| fragment.rect)
        .reduce(union_paint_rect)
}

fn union_paint_rect(left: PaintRect, right: PaintRect) -> PaintRect {
    let min_x = left.x.min(right.x);
    let min_y = left.y.min(right.y);
    let max_x = (left.x + left.width).max(right.x + right.width);
    let max_y = (left.y + left.height).max(right.y + right.height);
    PaintRect::new(
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    )
}

fn unrounded_global_origin<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> Point<f32>
where
    N: Copy + Debug + Eq + Hash,
{
    let mut origin = Point::ZERO;
    let mut current = Some(id);
    while let Some(box_id) = current {
        let layout_box = &world.boxes[box_id];
        origin.x += layout_box.unrounded_layout.location.x;
        origin.y += layout_box.unrounded_layout.location.y;
        current = layout_box.layout_parent;
    }
    origin
}

fn apply_static_position<N>(
    world: &mut LayoutWorld<N>,
    child: LayoutBoxId,
    area: PositionedContainingArea,
    static_position: PhysicalStaticPosition,
    numeric_parent_origin: Point<f32>,
) where
    N: Copy + Debug + Eq + Hash,
{
    let inset = world.boxes[child].style.numeric().inset();
    let both_horizontal_insets_auto = inset.left.is_auto() && inset.right.is_auto();
    let both_vertical_insets_auto = inset.top.is_auto() && inset.bottom.is_auto();
    if !both_horizontal_insets_auto && !both_vertical_insets_auto {
        return;
    }
    let layout = &mut world.boxes[child].unrounded_layout;
    let origin = static_position.margin_box_origin(layout.size, layout.margin);
    if both_horizontal_insets_auto {
        layout.location.x = area.origin.x + origin.x - numeric_parent_origin.x;
    }
    if both_vertical_insets_auto {
        layout.location.y = area.origin.y + origin.y - numeric_parent_origin.y;
    }
}

fn layout_inline_absolute_child<N>(
    world: &mut LayoutWorld<N>,
    child: LayoutBoxId,
    area: PositionedContainingArea,
    static_position: Point<f32>,
    inline_level: bool,
    numeric_parent_origin: Point<f32>,
) where
    N: Copy + Debug + Eq + Hash,
{
    let child_writing_mode = world.boxes[child].style.writing_mode();
    let style = world.boxes[child].style.numeric();
    if style.display() == Display::None || !style.position().is_out_of_flow() {
        return;
    }

    let area_width = area.size.width;
    let area_height = area.size.height;
    let percentage_basis = area.writing_mode.to_logical(area.size).inline_size;
    let aspect_ratio = style.aspect_ratio();
    let margin = style
        .margin()
        .map(|value| value.maybe_resolve(percentage_basis, resolve_stylo_calc_value));
    let padding = style
        .padding()
        .resolve_or_zero(Some(percentage_basis), resolve_stylo_calc_value);
    let border = style
        .border()
        .resolve_or_zero(Some(percentage_basis), resolve_stylo_calc_value);
    let padding_border_sum = (padding + border).sum_axes();
    let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
        padding_border_sum
    } else {
        Size::ZERO
    };
    let inset = style.inset();
    let left = inset
        .left
        .maybe_resolve(area_width, resolve_stylo_calc_value);
    let right = inset
        .right
        .maybe_resolve(area_width, resolve_stylo_calc_value);
    let top = inset
        .top
        .maybe_resolve(area_height, resolve_stylo_calc_value);
    let bottom = inset
        .bottom
        .maybe_resolve(area_height, resolve_stylo_calc_value);
    let block_auto_behavior = match child_writing_mode.block_axis() {
        AbsoluteAxis::Horizontal if left.is_some() && right.is_some() => {
            AutoSizeBehavior::StretchExplicit
        }
        AbsoluteAxis::Vertical if top.is_some() && bottom.is_some() => {
            AutoSizeBehavior::StretchExplicit
        }
        _ => AutoSizeBehavior::FitContent,
    };
    let style_size = style
        .size()
        .maybe_resolve(area.size, resolve_stylo_calc_value)
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    let min_size = style
        .min_size()
        .maybe_resolve(area.size, resolve_stylo_calc_value)
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment)
        .or(padding_border_sum.map(Some))
        .maybe_max(padding_border_sum);
    let max_size = style
        .max_size()
        .maybe_resolve(area.size, resolve_stylo_calc_value)
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    let mut known_dimensions = style_size.maybe_clamp(min_size, max_size);

    if let (None, Some(left), Some(right)) = (known_dimensions.width, left, right) {
        known_dimensions.width = Some(
            (area_width.maybe_sub(margin.left).maybe_sub(margin.right) - left - right).max(0.0),
        );
        known_dimensions = known_dimensions
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_clamp(min_size, max_size);
    }
    if let (None, Some(top), Some(bottom)) = (known_dimensions.height, top, bottom) {
        known_dimensions.height = Some(
            (area_height.maybe_sub(margin.top).maybe_sub(margin.bottom) - top - bottom).max(0.0),
        );
        known_dimensions = known_dimensions
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_clamp(min_size, max_size);
    }

    let available_space = Size {
        width: AvailableSpace::Definite(area_width.maybe_clamp(min_size.width, max_size.width)),
        height: AvailableSpace::Definite(area_height.maybe_clamp(min_size.height, max_size.height)),
    };
    if known_dimensions.width.is_none() {
        // CSS 2.2 §10.3.7 resolves an auto-width absolute box with at least
        // one auto horizontal inset as fit-content. Taffy's block/flex paths
        // already implement this contract, but an IFC's Parley placeholder
        // requires Moli to perform the same sizing at this custom seam.
        let non_auto_margin_width = margin.left.unwrap_or(0.0) + margin.right.unwrap_or(0.0);
        let available_width = match (left, right) {
            (Some(left), None) => area_width - left,
            (None, Some(right)) => area_width - right,
            (None, None) if area.direction == taffy::Direction::Rtl && inline_level => {
                static_position.x
            }
            (None, None) => area_width - static_position.x,
            (Some(_), Some(_)) => unreachable!("both insets already resolve auto width"),
        } - non_auto_margin_width;
        known_dimensions.width = Some(world.measure_fit_content_width(
            child,
            LayoutInput {
                known_dimensions,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: area.size.map(Some),
                parent_writing_mode: area.writing_mode,
                available_space,
                sizing_mode: SizingMode::ContentSize,
                sizing_purpose: SizingPurpose::IntrinsicContribution,
                run_mode: RunMode::ComputeSize,
                axis: taffy::RequestedAxis::Horizontal,
                block_auto_behavior,
                vertical_margins_are_collapsible: Line::FALSE,
            },
            available_width,
        ));
        known_dimensions = known_dimensions
            .maybe_apply_aspect_ratio(aspect_ratio)
            .maybe_clamp(min_size, max_size);
    }
    let measured_size = world
        .compute_child_layout(
            child.to_taffy(),
            LayoutInput {
                known_dimensions,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: area.size.map(Some),
                parent_writing_mode: area.writing_mode,
                available_space,
                sizing_mode: SizingMode::ContentSize,
                sizing_purpose: SizingPurpose::Layout,
                run_mode: RunMode::ComputeSize,
                axis: taffy::RequestedAxis::Both,
                block_auto_behavior,
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size;
    let final_size = known_dimensions
        .unwrap_or(measured_size)
        .maybe_clamp(min_size, max_size);
    let output = world.compute_child_layout(
        child.to_taffy(),
        LayoutInput {
            known_dimensions: final_size.map(Some),
            known_dimensions_are_definite: (final_size.map(Some))
                .zip_map(known_dimensions, |known, definite| {
                    known.is_none() || definite.is_some()
                }),
            parent_size: area.size.map(Some),
            parent_writing_mode: area.writing_mode,
            available_space,
            sizing_mode: SizingMode::ContentSize,
            sizing_purpose: SizingPurpose::Layout,
            run_mode: RunMode::PerformLayout,
            axis: taffy::RequestedAxis::Both,
            block_auto_behavior,
            vertical_margins_are_collapsible: Line::FALSE,
        },
    );

    let horizontal_margin = resolve_absolute_axis_margins(
        Line {
            start: margin.left,
            end: margin.right,
        },
        Line {
            start: left,
            end: right,
        },
        area_width,
        final_size.width,
        false,
        area.direction != taffy::Direction::Rtl,
    );
    let vertical_margin = resolve_absolute_axis_margins(
        Line {
            start: margin.top,
            end: margin.bottom,
        },
        Line {
            start: top,
            end: bottom,
        },
        area_height,
        final_size.height,
        true,
        true,
    );
    let resolved_margin = taffy::Rect {
        left: horizontal_margin.start,
        right: horizontal_margin.end,
        top: vertical_margin.start,
        bottom: vertical_margin.end,
    };
    let x = match (left, right) {
        (Some(left), Some(right)) => {
            if area.direction == taffy::Direction::Rtl {
                area_width - final_size.width - right - resolved_margin.right
            } else {
                left + resolved_margin.left
            }
        }
        (Some(left), None) => left + resolved_margin.left,
        (None, Some(right)) => area_width - final_size.width - right - resolved_margin.right,
        (None, None) if area.direction == taffy::Direction::Rtl && inline_level => {
            static_position.x - final_size.width - resolved_margin.right
        }
        (None, None) => static_position.x + resolved_margin.left,
    };
    let y = top
        .map(|top| top + resolved_margin.top)
        .or_else(|| {
            bottom.map(|bottom| area_height - final_size.height - bottom - resolved_margin.bottom)
        })
        .unwrap_or(static_position.y + resolved_margin.top);
    let scrollbar_size = world.get_scrollbar_insets(child.to_taffy()).sum_axes();
    world.boxes[child].unrounded_layout = Layout {
        order: 0,
        size: final_size,
        scrollable_overflow_rect: output.scrollable_overflow_rect,
        scrollbar_size,
        location: Point {
            x: area.origin.x + x - numeric_parent_origin.x,
            y: area.origin.y + y - numeric_parent_origin.y,
        },
        padding,
        border,
        margin: resolved_margin,
    };
}

pub struct ChildIter<'a>(std::slice::Iter<'a, LayoutBoxId>);

impl Iterator for ChildIter<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().copied().map(LayoutBoxId::to_taffy)
    }
}

impl<N> TraversePartialTree for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type ChildIter<'a>
        = ChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        if let Some(viewport) = self.viewport_layout_for_node(parent_node_id) {
            ChildIter(viewport.children.iter())
        } else {
            ChildIter(
                self.boxes[LayoutBoxId::from_taffy(parent_node_id)]
                    .layout_children
                    .iter(),
            )
        }
    }

    fn child_count(&self, parent_node_id: NodeId) -> usize {
        if let Some(viewport) = self.viewport_layout_for_node(parent_node_id) {
            viewport.children.len()
        } else {
            self.boxes[LayoutBoxId::from_taffy(parent_node_id)]
                .layout_children
                .len()
        }
    }

    fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
        if let Some(viewport) = self.viewport_layout_for_node(parent_node_id) {
            viewport.children[child_index].to_taffy()
        } else {
            self.boxes[LayoutBoxId::from_taffy(parent_node_id)].layout_children[child_index]
                .to_taffy()
        }
    }
}

impl<N> TraverseTree for LayoutWorld<N> where N: Copy + Debug + Eq + Hash {}

impl<N> LayoutPartialTree for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type CoreContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type CustomIdent = Atom;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        if let Some(viewport) = self.viewport_layout_for_node(node_id) {
            LayoutStyleView::explicit(&viewport.style)
        } else {
            self.boxes[LayoutBoxId::from_taffy(node_id)].style.numeric()
        }
    }

    fn get_writing_mode(&self, node_id: NodeId) -> taffy::WritingMode {
        if self.is_viewport_taffy_node(node_id) {
            taffy::WritingMode::HorizontalTb
        } else {
            self.boxes[LayoutBoxId::from_taffy(node_id)]
                .style
                .writing_mode()
        }
    }

    fn get_scrollbar_insets(&self, node_id: NodeId) -> taffy::Rect<f32> {
        if self.is_viewport_taffy_node(node_id) {
            // The synthetic viewport expresses its gutters as non-painted
            // borders so fixed positioning shares the reduced initial
            // containing block. Do not reserve them again as scrollbars.
            return taffy::Rect::ZERO;
        }
        let id = LayoutBoxId::from_taffy(node_id);
        if id == self.root || self.is_viewport_defining_body(id) {
            // Root gutters belong to the synthetic viewport. A defining
            // body's authored overflow has transferred to that same policy.
            taffy::Rect::ZERO
        } else {
            self.boxes[id].style.scrollbar_layout_insets(false)
        }
    }

    fn get_parent_writing_mode(&self, node_id: NodeId) -> taffy::WritingMode {
        if self.is_viewport_taffy_node(node_id) {
            return self.get_writing_mode(node_id);
        }
        let id = LayoutBoxId::from_taffy(node_id);
        self.boxes[id]
            .layout_parent
            .map(|parent| self.boxes[parent].style.writing_mode())
            .unwrap_or_else(|| self.get_writing_mode(node_id))
    }

    fn get_resolved_aspect_ratio(&self, node_id: NodeId) -> Option<taffy::ResolvedAspectRatio> {
        if let Some(viewport) = self.viewport_layout_for_node(node_id) {
            return viewport.style.aspect_ratio.and_then(|ratio| {
                taffy::ResolvedAspectRatio::new(ratio, viewport.style.box_sizing)
            });
        }
        self.boxes[LayoutBoxId::from_taffy(node_id)].resolved_aspect_ratio()
    }

    fn resolve_calc_value(&self, value: *const (), basis: f32) -> f32 {
        resolve_stylo_calc_value(value, basis)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        if let Some(viewport) = self.viewport_layout_for_node_mut(node_id) {
            viewport.unrounded_layout = *layout;
        } else {
            let id = LayoutBoxId::from_taffy(node_id);
            if self.boxes[id].unrounded_layout != *layout {
                self.record_numeric_layout_touch(id);
            }
            self.boxes[id].unrounded_layout = *layout;
        }
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        // Float parents own horizontal margin subtraction in both the Taffy
        // block path and Moli's Parley IFC path. The generic intrinsic
        // resolver follows Taffy's ordinary child-input contract and subtracts
        // the child's margins itself, so temporarily restore them here exactly
        // as the leaf adapter below does for final measurement.
        let intrinsic_inputs = if !self.is_viewport_taffy_node(node_id) {
            let id = LayoutBoxId::from_taffy(node_id);
            if box_is_effectively_floated(self, id) {
                let style = self.boxes[id].style.numeric();
                let margin = style
                    .margin()
                    .resolve_or_zero(inputs.parent_size.width, resolve_stylo_calc_value);
                LayoutInput {
                    available_space: inputs
                        .available_space
                        .map_width(|width| width.maybe_add(margin.left + margin.right)),
                    ..inputs
                }
            } else {
                inputs
            }
        } else {
            inputs
        };
        let resolved_width_inputs =
            taffy::compute::resolve_used_width_inputs(self, node_id, intrinsic_inputs);
        let inputs = LayoutInput {
            // The float parent has already removed horizontal margins from the
            // child's available space. Restoring them above is only an adapter
            // for Taffy's intrinsic resolver, which owns its own margin
            // subtraction; carrying that restored space into layout would make
            // an auto-width float stretch across its margins again. Only the
            // resolved border-box width crosses this seam.
            known_dimensions: resolved_width_inputs.inputs.known_dimensions,
            ..inputs
        };
        if self.is_viewport_taffy_node(node_id) {
            return compute_cached_layout(self, node_id, inputs, |world, node_id, inputs| {
                let mut output = compute_block_layout(world, node_id, inputs, None);
                if inputs.run_mode == RunMode::PerformLayout {
                    taffy::compute_oof_layout(world, node_id, &mut output);
                }
                output
            });
        }
        if self.should_hide(node_id, inputs) {
            return compute_hidden_layout(self, node_id);
        }
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        if inputs.run_mode == RunMode::ComputeSize
            && layout_box.kind.is_table_wrapper()
            && inputs.axis
                != taffy::RequestedAxis::from(layout_box.style.writing_mode().inline_axis())
        {
            // The compact intrinsic-size cache drops baselines. Table
            // measurement needs the complete result, without final fragments.
            // Buttons also set item_is_table for sizing, and their ordinary
            // measurements can omit baselines.
            if let Some(output) = self.boxes[id]
                .table_measure_cache
                .as_mut()
                .and_then(|cache| cache.get(inputs))
            {
                return output;
            }
            let output = self.compute_child_layout_uncached(node_id, inputs, None);
            self.boxes[id]
                .table_measure_cache
                .get_or_insert_with(Default::default)
                .store(inputs, output.clone());
            return output;
        }
        if self.measure_baselines && inputs.run_mode == RunMode::ComputeSize {
            return self.compute_cached_complete_measurement(id, inputs);
        }
        compute_cached_layout(self, node_id, inputs, |world, node_id, inputs| {
            world.compute_child_layout_uncached(node_id, inputs, None)
        })
    }

    fn compute_child_size(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> taffy::IntrinsicSizeResult {
        // Intrinsic requests consume size and provenance even when called
        // from a layout that needs a baseline.
        self.with_baseline_measurement(false, |world| {
            world
                .compute_child_layout(node_id, inputs)
                .into_intrinsic_size_result()
        })
    }
}

impl<N> CacheTree for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn cache_get(&mut self, node_id: NodeId, inputs: &LayoutInput) -> Option<LayoutOutput> {
        if let Some(viewport) = self.viewport_layout_for_node_mut(node_id) {
            viewport.cache.get(inputs)
        } else {
            let id = LayoutBoxId::from_taffy(node_id);
            let cached = self.numeric_cache(id).and_then(|cache| cache.get(inputs));
            if inputs.run_mode == RunMode::PerformLayout && cached.is_some() {
                self.note_retained_cache_access(id, true);
            }
            cached
        }
    }

    fn cache_store(&mut self, node_id: NodeId, inputs: &LayoutInput, output: LayoutOutput) {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            // Taffy's store ignores this mode; avoid allocating an empty cache.
            return;
        }
        if let Some(viewport) = self.viewport_layout_for_node_mut(node_id) {
            viewport.cache.store(inputs, output);
        } else {
            let id = LayoutBoxId::from_taffy(node_id);
            if inputs.run_mode == RunMode::PerformLayout {
                if let Some(stores) = &mut self.post_layout_cache_stores {
                    stores.push(id);
                }
                self.note_retained_cache_access(id, false);
                // A cache miss may rebuild inline fragments without changing
                // the outer numeric rectangle, so final-layout stores are also
                // first-class overflow dependencies.
                self.record_numeric_layout_touch(id);
                if self.positioned_layouts.is_some() {
                    positioned_scope::observe_positioned_layout(self, id, *inputs, &output);
                }
            }
            self.numeric_cache_mut(id).store(inputs, output);
        }
    }

    fn cache_clear(&mut self, node_id: NodeId) {
        if let Some(viewport) = self.viewport_layout_for_node_mut(node_id) {
            viewport.cache.clear();
        } else {
            self.clear_layout_caches(LayoutBoxId::from_taffy(node_id));
        }
    }
}

impl<N> LayoutBlockContainer for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type BlockContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }

    fn get_block_percentage_resolution_height(
        &self,
        node_id: NodeId,
        height: Option<f32>,
    ) -> Option<f32> {
        match self.table_cell_percentage_height {
            Some((cell, false)) if cell.to_taffy() == node_id => None,
            _ => height,
        }
    }

    fn block_alignment_includes_floats(&self, node_id: NodeId) -> bool {
        !self.is_viewport_taffy_node(node_id)
            && matches!(
                self.boxes[LayoutBoxId::from_taffy(node_id)].kind,
                LayoutBoxKind::TableCell | LayoutBoxKind::AnonymousTableCell
            )
    }

    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if self.should_hide(node_id, inputs) {
            return compute_hidden_layout(self, node_id);
        }
        // A block parent's intrinsic height calculation consumes the child's
        // collapsible-margin sets as well as its numeric size. Taffy's compact
        // measurement cache intentionally retains only the latter, so a cache
        // hit reconstructed as `LayoutOutput` would silently turn escaped
        // descendant margins into zero. Keep this legacy LayoutOutput path
        // uncached until block sizing uses the dedicated size protocol end to
        // end; final layout remains cached below.
        if inputs.run_mode == RunMode::ComputeSize {
            return self.compute_child_layout_uncached(node_id, inputs, block_context);
        }
        compute_cached_layout(self, node_id, inputs, |world, node_id, inputs| {
            world.compute_child_layout_uncached(node_id, inputs, block_context)
        })
    }
}

impl<N> LayoutFlexboxContainer for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type FlexboxContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }
}

impl<N> LayoutGridContainer for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    type GridContainerStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    type GridItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.get_core_container_style(child_node_id)
    }

    fn set_detailed_grid_info(
        &mut self,
        node_id: NodeId,
        detailed_grid_info: DetailedGridInfo<Atom>,
    ) {
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        let expose_to_cssom = !layout_box
            .capability_diagnostics
            .contains(&LayoutCapabilityDiagnostic::GridTemplateModeDeferred)
            // The current backend reports detailed Grid tracks in physical
            // axes. Publishing them for a vertical container would expose its
            // width as the used `grid-template-columns` inline size. Keep the
            // computed value until logical Grid constraints land in Taffy.
            && layout_box.style.uses_horizontal_writing_mode();
        let resolved_grid_tracks = expose_to_cssom
            .then(|| {
                crate::grid::project_resolved_grid_tracks(
                    &layout_box.style.numeric(),
                    &detailed_grid_info,
                )
            })
            .flatten();
        // The native OOF pass needs these positions even when the browser's
        // CSSOM projection deliberately retains the computed track value.
        self.native_grid_details.insert(
            id,
            taffy::DetailedLayoutInfo::Grid(Box::new(detailed_grid_info)),
        );
        if let Some(tracks) = resolved_grid_tracks {
            self.resolved_grid_tracks.insert(id, tracks);
        }
    }
}

impl<N> RoundTree for LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn is_out_of_flow(&self, _: NodeId) -> bool {
        false
    }
    fn hoisted_child_count(&self, _: NodeId) -> usize {
        0
    }
    fn get_hoisted_child_id(&self, _: NodeId, _: usize) -> NodeId {
        unreachable!()
    }

    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        if let Some(viewport) = self.viewport_layout_for_node(node_id) {
            viewport.unrounded_layout
        } else {
            self.boxes[LayoutBoxId::from_taffy(node_id)].unrounded_layout
        }
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        if self.is_viewport_taffy_node(node_id) {
            // Viewport nodes provide the rounding origin for their children.
            return;
        }
        let id = LayoutBoxId::from_taffy(node_id);
        if self.boxes[id].final_layout != *layout {
            self.record_numeric_layout_touch(id);
        }
        self.boxes[id].final_layout = *layout;
    }
}

impl<N> LayoutWorld<N>
where
    N: Copy + Debug + Eq + Hash,
{
    /// Obtain baselines and content bounds without publishing numeric or paint layout.
    pub(crate) fn measure_complete_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        debug_assert_eq!(inputs.run_mode, RunMode::ComputeSize);
        let outermost = self.complete_measurements.is_none();
        self.complete_measurements.get_or_insert_default();
        let output = self
            .with_baseline_measurement(true, |world| world.compute_child_layout(node_id, inputs));
        if outermost {
            self.complete_measurements = None;
        }
        output
    }

    fn compute_cached_complete_measurement(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let Some(measurements) = &mut self.complete_measurements else {
            return self.compute_child_layout_uncached(id.to_taffy(), inputs, None);
        };
        if let Some(output) = measurements
            .get_mut(&id)
            .and_then(|cache| cache.get(inputs))
        {
            return output;
        }
        // Calls with a live block context use compute_block_child_layout.
        let output = self.compute_child_layout_uncached(id.to_taffy(), inputs, None);
        self.complete_measurements
            .as_mut()
            .expect("complete measurement scope restored")
            .entry(id)
            .or_default()
            .store(inputs, output.clone());
        output
    }

    fn with_baseline_measurement<T>(
        &mut self,
        enabled: bool,
        measure: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = std::mem::replace(&mut self.measure_baselines, enabled);
        let output = measure(self);
        self.measure_baselines = previous;
        output
    }

    fn should_hide(&self, node_id: NodeId, inputs: LayoutInput) -> bool {
        inputs.run_mode == RunMode::PerformHiddenLayout
            || self.boxes[LayoutBoxId::from_taffy(node_id)]
                .style
                .numeric()
                .display()
                == Display::None
    }

    fn compute_child_layout_uncached(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        #[cfg(test)]
        {
            self.uncached_layout_calls += 1;
        }
        let mut output = self.compute_child_layout_for_box(node_id, inputs, block_context);
        if inputs.run_mode == RunMode::PerformLayout {
            taffy::compute_oof_layout(self, node_id, &mut output);
        }
        output
    }

    fn compute_child_layout_for_box(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        let kind = layout_box.kind;
        let display = layout_box.style.display();
        let inline_formatting_context = layout_box.inline_formatting_context;
        let is_replaced = layout_box.is_replaced();
        if is_replaced {
            return self.compute_leaf(id, inputs);
        }
        let inputs = if let Some(axes) = layout_box.size_query_axes() {
            let contains_requested_axes = match inputs.axis {
                taffy::RequestedAxis::Horizontal => axes.width,
                taffy::RequestedAxis::Vertical => axes.height,
                taffy::RequestedAxis::Both => axes.width && axes.height,
            };
            if inputs.run_mode == RunMode::ComputeSize
                && !self.measure_baselines
                && inputs.sizing_purpose != SizingPurpose::Layout
                && contains_requested_axes
            {
                return self.measure_size_contained_box(id, inputs, axes);
            }
            self.resolve_size_contained_layout(id, inputs, axes)
        } else {
            inputs
        };

        if inline_formatting_context {
            return self.compute_inline_formatting_context(id, inputs, block_context);
        }

        if self.measure_baselines
            && inputs.run_mode == RunMode::ComputeSize
            && !kind.is_table_wrapper()
        {
            let mut tree = FullMeasurementTree(self);
            let full_inputs = LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            };
            return if display.is_flex_container() {
                compute_flexbox_layout(&mut tree, node_id, full_inputs)
            } else if display.is_grid_container() {
                compute_grid_layout(&mut tree, node_id, full_inputs)
            } else {
                compute_block_layout(&mut tree, node_id, full_inputs, block_context)
            };
        }

        // Pseudo origins retain a pseudo-specific box kind, so their computed
        // display cannot be recovered from the kind. Dispatch their formatting
        // context exactly like a principal box. Table remains the explicit
        // conservative block fallback until its dedicated numeric phase.
        if display.is_flex_container() {
            return compute_flexbox_layout(self, node_id, inputs);
        }
        if display.is_grid_container() {
            return compute_grid_layout(self, node_id, inputs);
        }
        if kind.is_table_wrapper() {
            // Isolate temporary cell styles and percentage height bases.
            let outer_measurements = self.complete_measurements.take();
            let output = compute_table_layout(self, id, inputs);
            self.complete_measurements = outer_measurements;
            return output;
        }
        if display.is_table() {
            return compute_block_layout(self, node_id, inputs, block_context);
        }

        match kind {
            LayoutBoxKind::PrincipalFlex | LayoutBoxKind::PrincipalInlineFlex => {
                compute_flexbox_layout(self, node_id, inputs)
            }
            LayoutBoxKind::PrincipalGrid | LayoutBoxKind::PrincipalInlineGrid => {
                compute_grid_layout(self, node_id, inputs)
            }
            LayoutBoxKind::PrincipalBlock
            | LayoutBoxKind::PrincipalFlowRoot
            | LayoutBoxKind::PrincipalInlineBlock
            | LayoutBoxKind::ListItem
            | LayoutBoxKind::InlineListItem
            | LayoutBoxKind::TableWrapper
            | LayoutBoxKind::InlineTableWrapper
            | LayoutBoxKind::TableCaption
            | LayoutBoxKind::TableRowGroup
            | LayoutBoxKind::TableHeaderGroup
            | LayoutBoxKind::TableFooterGroup
            | LayoutBoxKind::TableColumnGroup
            | LayoutBoxKind::TableRow
            | LayoutBoxKind::TableCell
            | LayoutBoxKind::FormControl
            | LayoutBoxKind::AnonymousBlock
            | LayoutBoxKind::AnonymousFlexItem
            | LayoutBoxKind::AnonymousGridItem
            | LayoutBoxKind::AnonymousTableWrapper
            | LayoutBoxKind::AnonymousTableRowGroup
            | LayoutBoxKind::AnonymousTableRow
            | LayoutBoxKind::AnonymousTableCell => {
                compute_block_layout(self, node_id, inputs, block_context)
            }
            LayoutBoxKind::PrincipalInline
            | LayoutBoxKind::InlineContinuation
            | LayoutBoxKind::TableColumn
            | LayoutBoxKind::Text
            | LayoutBoxKind::LineBreak
            | LayoutBoxKind::PseudoMarker
            | LayoutBoxKind::PseudoBefore
            | LayoutBoxKind::PseudoAfter
            | LayoutBoxKind::Replaced => self.compute_leaf(id, inputs),
        }
    }

    fn compute_leaf(&mut self, id: LayoutBoxId, inputs: LayoutInput) -> LayoutOutput {
        let layout_box = &self.boxes[id];
        let style = layout_box.style.numeric();
        let text = layout_box.text.clone();
        let font_size = layout_box.style.font_size();
        let line_height = layout_box.style.line_height();
        let writing_mode = layout_box.style.writing_mode();
        let replaced_context = layout_box.replaced_context;
        let resolved_aspect_ratio = layout_box.resolved_aspect_ratio();

        if let Some(context) = replaced_context {
            // In-flow block children and floats receive space after their
            // horizontal margins. Grid's final item layout (including its
            // two-axis abspos measurement) removes margins in both axes;
            // its single-axis track contributions still include them.
            // Atomic inlines use margin-inclusive space. Flex now removes
            // margins before both measuring and laying out its children.
            // Select by the actual parent algorithm: flex/grid items are also
            // blockified and ignore their authored float.
            let parent_is_grid = layout_box
                .layout_parent
                .is_some_and(|parent| self.boxes[parent].style.display().is_grid_container());
            let parent_is_flex = layout_box
                .layout_parent
                .is_some_and(|parent| self.boxes[parent].style.display().is_flex_container());
            let available_space_margins = if parent_is_flex
                || (parent_is_grid && inputs.axis == taffy::RequestedAxis::Both)
            {
                AvailableSpaceMargins::Excluded
            } else if !style.position().is_out_of_flow()
                && (box_is_effectively_floated(self, id)
                    || layout_box
                        .layout_parent
                        .is_none_or(|parent| original_parent_uses_block_layout(self, parent)))
            {
                AvailableSpaceMargins::HorizontalExcluded
            } else {
                AvailableSpaceMargins::Included
            };
            // `measure_replaced` is the complete CSS replaced-element sizing
            // algorithm ported from Blitz: it resolves preferred/min/max
            // sizes and returns a border-box size. Taffy's generic leaf
            // helper instead expects a content-box measurement callback and
            // adds CSS padding and borders itself. Routing the complete
            // replaced result through that helper would therefore apply the
            // box model twice (most visibly on padded form controls).
            let size = measure_replaced(
                inputs.known_dimensions,
                inputs.parent_size,
                inputs.available_space,
                available_space_margins,
                &context,
                resolved_aspect_ratio,
                &style,
                writing_mode,
                inputs.sizing_mode,
                inputs.axis,
            );
            return LayoutOutput::from_sizes(size, size);
        }

        let scrollbar_insets = self.get_scrollbar_insets(id.to_taffy());
        let context = LeafLayoutContext::new(writing_mode, resolved_aspect_ratio, scrollbar_insets);
        compute_leaf_layout_with_context(
            inputs,
            &style,
            context,
            resolve_stylo_calc_value,
            |known_dimensions, available_space| {
                if let Some(text) = text.as_deref() {
                    measure_text(
                        text,
                        font_size,
                        line_height,
                        known_dimensions,
                        available_space,
                    )
                } else {
                    Size {
                        width: known_dimensions.width.unwrap_or(0.0),
                        height: known_dimensions.height.unwrap_or(0.0),
                    }
                }
            },
        )
    }

    fn compute_inline_formatting_context(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        mut block_context: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let scrollbar_insets = self.get_scrollbar_insets(id.to_taffy());
        let writing_mode = self.boxes[id].style.writing_mode();
        let resolved_aspect_ratio = self.boxes[id].resolved_aspect_ratio();
        let is_floated = box_is_effectively_floated(self, id);
        let alignment = self.boxes[id].style.text_align();
        let final_layout_requested = inputs.run_mode == RunMode::PerformLayout;
        let upright = self.boxes[id]
            .inline_layout
            .as_ref()
            .is_some_and(|context| context.has_upright_shaping())
            && !block_context
                .as_ref()
                .is_some_and(|context| context.has_floats());
        let text_writing_mode = if upright {
            writing_mode
        } else {
            taffy::WritingMode::HorizontalTb
        };
        let numeric_inputs = (self.inline_numeric_reuse.is_some()
            && self
                .table_cell_percentage_height
                .is_none_or(|(cell, _)| cell != id)
            && !self.boxes[id].kind.is_internal_table_box()
            && !is_floated
            && !block_context
                .as_ref()
                .is_some_and(|context| context.has_floats())
            && self.boxes[id]
                .inline_layout
                .as_ref()
                .is_some_and(|context| context.objects.is_empty()))
        .then(|| InlineNumericInputs {
            layout: inputs,
            writing_mode,
            resolved_aspect_ratio,
            scrollbar_insets,
            display: self.boxes[id].style.display(),
            alignment,
            direction: self.boxes[id].style.direction(),
            parent_is_flex_or_grid: self.boxes[id].layout_parent.is_some_and(|parent| {
                let display = self.boxes[parent].style.display();
                display.is_flex_container() || display.is_grid_container()
            }),
        });
        let measurement_inputs = numeric_inputs
            .filter(|_| inputs.run_mode == RunMode::ComputeSize)
            .map(|numeric| InlineMeasurementInputs {
                numeric,
                measure_baselines: self.measure_baselines,
            });
        if let Some(measurement_inputs) = measurement_inputs
            && let Some(reuse) = self.inline_numeric_reuse.as_mut()
            && let Some(output) =
                reuse.lookup_measurement(id, measurement_inputs, &self.boxes[id].style.numeric)
        {
            // The size cache preserves the effective constraints, purpose, and
            // baseline mode independently of the owner's accepted lines.
            return output;
        }
        let final_numeric_inputs = numeric_inputs.filter(|_| !self.measure_baselines);
        if final_layout_requested && let Some(reuse) = self.inline_numeric_reuse.as_mut() {
            let has_accepted_output = self.boxes[id]
                .inline_layout
                .as_ref()
                .is_some_and(|context| context.laid_out.is_some());
            if let Some(numeric_inputs) = final_numeric_inputs
                && has_accepted_output
                && let Some(output) =
                    reuse.lookup(id, numeric_inputs, &self.boxes[id].style.numeric)
            {
                // Pure-text results contain only local geometry. With no
                // floats, the normal algorithm neither reads BFC offsets
                // nor mutates its float state. The parent still positions
                // this box and projection uses the current frame/scroll.
                return output;
            }
            // The following calculation can replace accepted lines. Its
            // old key must not survive an ineligible or changed request.
            reuse.remove(id);
        }
        let source = &self.boxes[id].style.numeric;
        if numeric_inputs.is_some() {
            // Share the classification with the snapshot stored on a cache miss.
            source.comparison_lengths();
        }
        let numeric = source.clone();
        let style = numeric.view();
        // The 0.15 leaf contract takes space after margins. Both the native
        // block parent and the IFC float parent already supply that space.
        let leaf_inputs = inputs;
        // The leaf adapter's size-only shortcut drops the line baselines.
        // Only the adapter needs full measurement: the original inputs still
        // keep Parley on its measurement path without final paint fragments.
        let leaf_inputs = if self.measure_baselines && inputs.run_mode == RunMode::ComputeSize {
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..leaf_inputs
            }
        } else {
            leaf_inputs
        };
        let mut inline_context = self.boxes[id]
            .inline_layout
            .take()
            .unwrap_or_else(|| Box::new(empty_inline_context(id)));
        // Reuse one mutable Parley paragraph throughout the ordinary
        // intrinsic -> final sequence. A later intrinsic probe clones lazily
        // from the accepted result, and only if Taffy actually invokes the
        // measure callback, so paint never observes probe line breaks.
        let mut text_layout = inline_context.measurement_slot(upright).take();
        let final_reuses_accepted_layout = final_layout_requested
            && text_layout.is_none()
            && inline_context
                .laid_out
                .as_ref()
                .is_some_and(|layout| layout.is_upright_vertical() == upright);
        if final_reuses_accepted_layout {
            text_layout = inline_context.laid_out.take();
        }
        let mut content_widths = std::mem::take(&mut inline_context.content_widths);
        let context = LeafLayoutContext::new(writing_mode, resolved_aspect_ratio, scrollbar_insets);
        let mut measure_leaf = |used_height: Option<f32>| {
            let mut leaf_inputs = leaf_inputs;
            if let Some(size) = used_height {
                leaf_inputs.known_dimensions.height = Some(size);
            }
            let mut measurement = None;
            let output = compute_leaf_layout_with_context(
                leaf_inputs,
                &style,
                context,
                resolve_stylo_calc_value,
                |known_dimensions, available_space| {
                    // Convert the known border-box dimensions to the content
                    // space Taffy resolved for the paragraph.
                    let mut known_dimensions = known_dimensions
                        .zip_map(available_space, |known, available| {
                            known.and_then(|_| available.into_option())
                        });
                    if used_height.is_some() {
                        known_dimensions.height = available_space.height.into_option();
                    }
                    let text_layout = text_layout.get_or_insert_with(|| {
                        inline_context
                            .laid_out
                            .as_ref()
                            .filter(|layout| layout.is_upright_vertical() == upright)
                            .cloned()
                            .unwrap_or_default()
                    });
                    let result = self.measure_inline_context(
                        id,
                        inputs,
                        known_dimensions,
                        available_space,
                        alignment,
                        &inline_context,
                        text_layout,
                        &mut content_widths,
                        is_floated,
                        block_context.as_deref_mut(),
                        text_writing_mode,
                    );
                    let size = result.size;
                    measurement = Some(result);
                    size
                },
            );
            (output, measurement)
        };
        let (mut output, measurement) = measure_leaf(None);
        let measurement_was_produced = measurement.is_some();

        if let Some(mut measurement) = measurement {
            let percentage_basis = inputs
                .constraint_space(writing_mode)
                .margin_padding_percentage_basis();
            let padding = style
                .padding()
                .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
            let border = style
                .border()
                .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
            let content_insets = (padding + border + scrollbar_insets).sum_axes();
            let resolve_content_size =
                |size: Size<f32>| (size - content_insets).map(|value| value.max(0.0));
            let mut content_box_size = resolve_content_size(output.size);
            if upright && final_layout_requested {
                let height = content_box_size.height;
                let tolerance = height.abs().max(1.0) * f32::EPSILON * 8.0;
                if (measurement.size.height - height).abs() > tolerance {
                    // Taffy clamps an automatic height after the first measure.
                    // Rebreak and align to the used size, and measure the resulting columns.
                    let (resolved_output, resolved_measurement) =
                        measure_leaf(Some(output.size.height));
                    output = resolved_output;
                    measurement =
                        resolved_measurement.expect("final layout measures the used height");
                    content_box_size = resolve_content_size(output.size);
                }
            }
            let text_layout = text_layout
                .as_ref()
                .expect("an inline measurement must retain its Parley layout");
            let content_box_height = content_box_size.height;
            let vertical_coordinates = (!text_writing_mode.is_horizontal()).then(|| {
                crate::inline::VerticalInlineCoordinates::new(
                    text_writing_mode,
                    content_box_size.width,
                )
            });
            let available_block_size = if vertical_coordinates.is_some() {
                content_box_size.width
            } else {
                content_box_height
            };
            let block_offset = single_subject_block_alignment_offset(
                Some(style.align_content()),
                available_block_size - measurement.alignment_block_size,
            );
            measurement.translate_block_axis(block_offset);
            let block_start_inset = match text_writing_mode {
                taffy::WritingMode::VerticalRl => {
                    padding.right + border.right + scrollbar_insets.right
                }
                taffy::WritingMode::VerticalLr => {
                    padding.left + border.left + scrollbar_insets.left
                }
                _ => padding.top + border.top + scrollbar_insets.top,
            };
            output.block_content_end =
                Some(measurement.alignment_block_size + block_start_inset + block_offset);
            if let Some(coordinates) = vertical_coordinates {
                let x = padding.left + border.left + scrollbar_insets.left;
                output.horizontal_baselines.first = measurement
                    .first_baseline
                    .map(|baseline| x + coordinates.block_position(baseline));
                output.horizontal_baselines.last = measurement
                    .last_baseline
                    .map(|baseline| x + coordinates.block_position(baseline));
            } else {
                output.scrollable_overflow_rect.bottom =
                    output.scrollable_overflow_rect.bottom.max(
                        measurement.scrollable_block_size
                            + padding.top
                            + padding.bottom
                            + block_offset.max(0.0),
                    );
                output.baselines.first = measurement
                    .first_baseline
                    .map(|baseline| baseline + block_start_inset);
                output.baselines.last = measurement
                    .last_baseline
                    .map(|baseline| baseline + block_start_inset);
            }
            if measurement.has_non_phantom_line {
                output.margins_can_collapse_through = false;
            }
            if inputs.run_mode == RunMode::PerformLayout {
                // Intrinsic and flex/grid probes need only the numeric IFC
                // result. Materialize CSSOM/paint fragments once, after the
                // accepted layout has received its final block alignment.
                let line_placements = measurement
                    .line_placements
                    .as_ref()
                    .expect("final inline layout must retain line placements");
                if let Some(clamp) = inline_context.line_clamp.as_mut() {
                    clamp.show_marker = measurement.show_clamp_marker;
                }
                let fragments = build_inline_fragments(
                    &inline_context,
                    text_layout,
                    line_placements,
                    vertical_coordinates,
                );
                self.position_inline_objects(
                    &inline_context,
                    text_layout,
                    &measurement,
                    Point {
                        x: padding.left + border.left + scrollbar_insets.left,
                        y: padding.top + border.top + scrollbar_insets.top,
                    },
                    content_box_size,
                    self.boxes[id].style.direction(),
                );
                inline_context.fragments = fragments;
                inline_context.line_placements = measurement
                    .line_placements
                    .take()
                    .expect("final inline layout lost its line placements");
            }
        }

        if (final_layout_requested && measurement_was_produced) || final_reuses_accepted_layout {
            inline_context.accept_layout(text_layout);
        } else {
            *inline_context.measurement_slot(upright) = text_layout;
        }
        inline_context.content_widths = content_widths;

        if let Some(reuse) = self.inline_numeric_reuse.as_mut() {
            if let Some(measurement_inputs) = measurement_inputs
                && measurement_was_produced
            {
                // A known-size shortcut does no text work. Storing it would
                // allocate and charge a cache to avoid a few scalar operations.
                reuse.store_measurement(id, measurement_inputs, numeric, output.clone());
            } else if final_layout_requested
                && measurement_was_produced
                && let Some(numeric_inputs) = final_numeric_inputs
            {
                reuse.store(id, numeric_inputs, numeric, output.clone());
            }
        }
        self.boxes[id].inline_layout = Some(inline_context);
        output
    }

    fn measure_inline_context(
        &mut self,
        owner: LayoutBoxId,
        inputs: LayoutInput,
        known_dimensions: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        alignment: parley::Alignment,
        context: &InlineFormattingContext,
        layout: &mut parley::Layout<crate::stylo_to_parley::TextBrush>,
        content_widths_memo: &mut InlineContentWidthsMemo,
        is_floated: bool,
        block_context: Option<&mut BlockContext<'_>>,
        text_writing_mode: taffy::WritingMode,
    ) -> InlineMeasurement {
        // Parley receives logical inline and block dimensions as width and
        // height. Its normal line breaks then describe columns in vertical flow.
        let vertical = !text_writing_mode.is_horizontal();
        let (known_dimensions, available_space, inline_axis) = if vertical {
            (
                known_dimensions.transpose(),
                available_space.transpose(),
                AbsoluteAxis::Vertical,
            )
        } else {
            (known_dimensions, available_space, AbsoluteAxis::Horizontal)
        };
        // A previous probe may have justified its accepted lines, which
        // changes whitespace cluster advances in place. Start the next probe
        // by asking Parley to undo that line-specific state before intrinsic
        // widths inspect the shared shaped paragraph. This clears only line
        // output and retains the expensive shaping allocations.
        reset_inline_layout_for_probe(layout);

        let parent_writing_mode = self.boxes[owner].style.writing_mode();
        let mut child_inputs = LayoutInput {
            run_mode: inputs.run_mode,
            sizing_mode: SizingMode::InherentSize,
            sizing_purpose: inputs.sizing_purpose,
            axis: inputs.axis,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: available_space.into_options(),
            parent_writing_mode,
            available_space,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        if self.boxes[owner].kind == LayoutBoxKind::AnonymousBlock {
            // Skip the anonymous wrapper when resolving percentage heights.
            // Its parent supplies the containing block's content-box height.
            child_inputs.parent_size.height = inputs.parent_size.height;
        } else if self.table_cell_percentage_height == Some((owner, false))
            || (inputs.known_dimensions.height.is_some()
                && !inputs.known_dimensions_are_definite.height)
        {
            child_inputs.parent_size.height = None;
        }
        // A float's max-content contribution is measured independently from
        // the finite line slot it will eventually occupy. Final fit-content
        // layout still uses the IFC owner's content width; it must not use
        // MaxContent or the current exclusion slot as its available width.
        let float_max_content_inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: taffy::RequestedAxis::Horizontal,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            ..child_inputs
        };
        // CSS Sizing resolves cyclic percentages against zero while measuring
        // intrinsic contributions. Keeping the basis as `None` discards the
        // entire calc expression, including its absolute term (for example
        // `calc(0% + 30px)`). A final definite-width layout still supplies its
        // actual basis here.
        let percentage_basis =
            inline_percentage_basis(available_space.width, inputs.sizing_purpose);
        let mut atomic = vec![None; context.objects.len()];
        let mut atomic_baseline_ascents = vec![None; context.objects.len()];
        let mut structural_edge_contributions =
            vec![InlineEdgeContribution::default(); context.objects.len()];
        let mut floats = Vec::new();

        for (inline_box, object) in layout.inline_boxes_mut().zip(&context.objects) {
            match object.role {
                InlineObjectRole::Atomic => {
                    let margins = self.boxes[object.box_id]
                        .style
                        .numeric()
                        .margin()
                        .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
                    let baseline = self.atomic_inline_baseline_kind(object.box_id);
                    let child_output = self.compute_atomic_inline_layout(
                        object.box_id,
                        child_inputs,
                        margins.left + margins.right,
                        baseline.is_some()
                            && object.vertical_align.kind == crate::LayoutInlineAlignment::Baseline,
                    );
                    inline_box.width =
                        (margins.left + margins.right + child_output.size.width).max(0.0);
                    inline_box.height =
                        (margins.top + margins.bottom + child_output.size.height).max(0.0);
                    let object_index = usize::try_from(inline_box.id)
                        .expect("Parley returned an inline object id outside usize");
                    atomic_baseline_ascents[object_index] = baseline
                        .and_then(|baseline| match baseline {
                            AtomicInlineBaseline::First => child_output.baselines.first,
                            AtomicInlineBaseline::Last => child_output.baselines.last,
                        })
                        .map(|baseline| margins.top + baseline);
                    atomic[object_index] = Some(AtomicMeasurement {
                        output: child_output,
                        margins,
                    });
                }
                InlineObjectRole::OutOfFlow => {
                    inline_box.width = 0.0;
                    inline_box.height = 0.0;
                }
                InlineObjectRole::Float => {
                    inline_box.width = 0.0;
                    inline_box.height = 0.0;
                }
                InlineObjectRole::StartEdge | InlineObjectRole::EndEdge => {
                    let child_style = &self.boxes[object.box_id].style;
                    let margins = child_style
                        .numeric()
                        .margin()
                        .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
                    let padding = child_style
                        .numeric()
                        .padding()
                        .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
                    let border = child_style
                        .numeric()
                        .border()
                        .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
                    let logical_start = object.role == InlineObjectRole::StartEdge;
                    let physical_left =
                        logical_start == (child_style.direction() == InlineDirection::Ltr);
                    let inline_padding_border = if child_style.uses_horizontal_writing_mode() {
                        (padding.left + border.left, padding.right + border.right)
                    } else {
                        (padding.top + border.top, padding.bottom + border.bottom)
                    };
                    let has_border_or_padding = if physical_left {
                        inline_padding_border.0 != 0.0
                    } else {
                        inline_padding_border.1 != 0.0
                    };
                    let (margin, padding, border) = if physical_left {
                        (margins.left, padding.left, border.left)
                    } else {
                        (margins.right, padding.right, border.right)
                    };
                    inline_box.width = (margin + padding + border).max(0.0);
                    inline_box.height = 0.0;
                    let object_index = usize::try_from(inline_box.id)
                        .expect("Parley returned an inline object id outside usize");
                    structural_edge_contributions[object_index] = InlineEdgeContribution {
                        creates_line: margin != 0.0 || padding != 0.0 || border != 0.0,
                        has_border_or_padding,
                    };
                }
            }
        }

        let containing_width = known_dimensions
            .width
            .or_else(|| available_space.width.into_option())
            .unwrap_or_default();
        let (indent, indent_options) = self.boxes[owner].style.text_indent(containing_width);
        layout.set_text_indent(indent, indent_options);
        // Inline-object dimensions can depend on the current Taffy probe. A
        // pure-text IFC has no such mutable input, so its shaped cluster scan
        // can be shared by all intrinsic and final probes in this fresh pass.
        let content_widths =
            content_widths_memo.content_widths_for_probe(layout, indent, indent_options);
        let has_definite_width = known_dimensions.width.is_some()
            || inputs.known_dimensions.get_abs(inline_axis).is_some()
            || self.boxes[owner]
                .style
                .numeric()
                .size()
                .get_abs(inline_axis)
                .maybe_resolve(
                    inputs.parent_size.get_abs(inline_axis),
                    resolve_stylo_calc_value,
                )
                .is_some();
        let is_unstretched_flex_or_grid_item = inputs.run_mode == RunMode::PerformLayout
            && inputs.known_dimensions.get_abs(inline_axis).is_none()
            && self.boxes[owner].layout_parent.is_some_and(|parent| {
                let display = self.boxes[parent].style.display();
                display.is_flex_container() || display.is_grid_container()
            });
        let is_intrinsic_contribution = matches!(
            inputs.sizing_purpose,
            SizingPurpose::IntrinsicContribution | SizingPurpose::ContentProbe
        );
        let shrink_to_fit = !has_definite_width
            && (vertical
                || is_floated
                // A content-based block parent can probe this IFC with a
                // finite available width while its own content width is still
                // unknown. That is an intrinsic contribution, so clamp the
                // available width between the IFC's min/max-content sizes
                // instead of stretching to the probe constraint.
                || is_intrinsic_contribution
                // Flex/grid layout passes an auto inline size as unknown when
                // cross-axis stretch does not apply. In final layout that item
                // must return its fit-content width within the definite area.
                // Restrict this to actual flex/grid items: internal IFCs such
                // as form-control content are also measured with an unknown
                // width but deliberately fill their supplied content area.
                || is_unstretched_flex_or_grid_item
                || matches!(
                    self.boxes[owner].style.display(),
                    crate::LayoutDisplay::InlineBlock | crate::LayoutDisplay::InlineListItem
                )
                || self.boxes[owner].style.numeric().is_table());
        let min_float_inputs = LayoutInput {
            available_space: Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::MaxContent,
            },
            ..float_max_content_inputs
        };
        let mut float_min_width: f32 = 0.0;
        let mut float_max_width: f32 = 0.0;
        let mut left_band: f32 = 0.0;
        let mut right_band: f32 = 0.0;
        if !matches!(available_space.width, AvailableSpace::Definite(_)) || shrink_to_fit {
            for object in context
                .objects
                .iter()
                .filter(|object| object.role == InlineObjectRole::Float)
            {
                let style = self.boxes[object.box_id].style.numeric();
                let float = style.float();
                let clear = style.clear();
                let margin = style
                    .margin()
                    .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
                if matches!(clear, taffy::Clear::Left | taffy::Clear::Both) {
                    left_band = 0.0;
                }
                if matches!(clear, taffy::Clear::Right | taffy::Clear::Both) {
                    right_band = 0.0;
                }
                let child = object.box_id.to_taffy();
                let min_width = self.compute_child_size(child, min_float_inputs).size.width;
                let max_width = self
                    .compute_child_size(child, float_max_content_inputs)
                    .size
                    .width;
                float_min_width = float_min_width.max(min_width + margin.left + margin.right);
                let outer_width = max_width + margin.left + margin.right;
                match float {
                    taffy::Float::Left => left_band += outer_width,
                    taffy::Float::Right => right_band += outer_width,
                    taffy::Float::None => {}
                }
                float_max_width = float_max_width.max(left_band + right_band);
            }
        }
        // Intrinsic block probes can pass a negative known width when margins
        // exceed the containing block. Clamp both known and measured widths:
        // the float slots are nonnegative, and Parley requires each line's
        // available width to be no greater than the paragraph's width.
        let mut width = known_dimensions
            .width
            .unwrap_or_else(|| match available_space.width {
                AvailableSpace::MinContent => content_widths.min.max(float_min_width),
                AvailableSpace::MaxContent => content_widths.max + float_max_width,
                // Taffy has already resolved and clamped the content-box
                // inline size before invoking the leaf measure function. A
                // normal block IFC must lay out into that definite width;
                // shrinking it to max-content here made RTL alignment and
                // text-indent observe an unrelated inner width.
                AvailableSpace::Definite(limit) if shrink_to_fit => (content_widths.max
                    + float_max_width)
                    .min(limit)
                    .max(content_widths.min.max(float_min_width)),
                AvailableSpace::Definite(limit) => limit,
            })
            .max(0.0);
        let owner_style = self.boxes[owner].style.numeric();
        if shrink_to_fit
            && !(vertical && inputs.run_mode == RunMode::PerformLayout)
            && inputs.sizing_mode == SizingMode::InherentSize
            && let Some(mut minimum) = owner_style.min_size().get_abs(inline_axis).maybe_resolve(
                inputs.parent_size.get_abs(inline_axis),
                resolve_stylo_calc_value,
            )
        {
            // The leaf adapter constrains the outer box after measuring. Its
            // minimum must also constrain the paragraph before line alignment.
            if owner_style.box_sizing() == BoxSizing::BorderBox {
                let basis = inputs
                    .constraint_space(parent_writing_mode)
                    .margin_padding_percentage_basis();
                let padding = owner_style
                    .padding()
                    .resolve_or_zero(basis, resolve_stylo_calc_value);
                let border = owner_style
                    .border()
                    .resolve_or_zero(basis, resolve_stylo_calc_value);
                minimum -= padding.sum_axes().get_abs(inline_axis)
                    + border.sum_axes().get_abs(inline_axis);
            }
            minimum -= self
                .get_scrollbar_insets(owner.to_taffy())
                .sum_axes()
                .get_abs(inline_axis);
            width = width.max(minimum.max(0.0));
        }
        // Taffy may feed an intrinsic inline size back through a quantized
        // definite flex/grid constraint, while Parley's content-width and
        // line-breaking passes can accumulate the same glyph advances in a
        // slightly different order. Preserve the max-content boundary plus a
        // small floating-point margin when those widths differ only by noise.
        // Otherwise a one-line flex item can immediately rewrap during final
        // layout. Keep genuinely constrained widths unchanged so normal
        // wrapping is unaffected.
        let intrinsic_max_width = content_widths.max + float_max_width;
        let intrinsic_tolerance = width.abs().max(1.0) * f32::EPSILON * 8.0;
        let line_break_width = if intrinsic_max_width <= width + intrinsic_tolerance {
            width.max(intrinsic_max_width + intrinsic_tolerance)
        } else {
            width
        };
        let max_advance = match available_space.width {
            AvailableSpace::MaxContent
                if !(vertical && inputs.run_mode == RunMode::PerformLayout) =>
            {
                None
            }
            _ => Some(line_break_width),
        };
        let has_inline_float = context
            .objects
            .iter()
            .any(|object| object.role == InlineObjectRole::Float);
        let mut float_height = None;
        let mut alignment_float_height = 0.0;
        let mut float_line_clearances = Vec::new();
        let mut show_clamp_marker = false;
        if has_inline_float
            || block_context
                .as_ref()
                .is_some_and(|context| context.has_floats())
        {
            let container_style = self.boxes[owner].style.numeric();
            let padding = container_style
                .padding()
                .resolve_or_zero(inputs.parent_size.width, resolve_stylo_calc_value);
            let border = container_style
                .border()
                .resolve_or_zero(inputs.parent_size.width, resolve_stylo_calc_value);
            let padding_border = padding + border;
            if let Some(block_context) = block_context {
                let contains_floats = block_context.is_bfc_root();
                if contains_floats {
                    block_context.set_width(width + padding_border.left + padding_border.right);
                }
                let mut content_context = block_context.sub_context(
                    padding_border.top,
                    [padding_border.left, padding_border.right],
                );
                float_line_clearances = self.break_inline_lines_with_floats(
                    context,
                    layout,
                    width,
                    child_inputs,
                    &mut content_context,
                    Point {
                        x: padding_border.left,
                        y: padding_border.top,
                    },
                    &mut floats,
                );
                alignment_float_height = content_context.floated_content_height_contribution();
                if contains_floats {
                    float_height = Some(alignment_float_height);
                }
            } else {
                let mut formatting_context = BlockFormattingContext::new();
                let mut root_context = formatting_context.root_block_context();
                root_context.set_width(width + padding_border.left + padding_border.right);
                let mut content_context = root_context.sub_context(
                    padding_border.top,
                    [padding_border.left, padding_border.right],
                );
                float_line_clearances = self.break_inline_lines_with_floats(
                    context,
                    layout,
                    width,
                    child_inputs,
                    &mut content_context,
                    Point {
                        x: padding_border.left,
                        y: padding_border.top,
                    },
                    &mut floats,
                );
                alignment_float_height = content_context.floated_content_height_contribution();
                float_height = Some(alignment_float_height);
            }
        } else {
            show_clamp_marker = break_inline_lines(context, layout, max_advance);
        }
        position_inline_edges(self, context, layout);
        layout.align(
            alignment,
            AlignmentOptions {
                align_when_overflowing: false,
                last_line_alignment: None,
            },
        );

        let (line_metrics, line_placements) = if inputs.run_mode == RunMode::PerformLayout {
            let (placements, metrics) = build_inline_line_placements(
                context,
                layout,
                &atomic_baseline_ascents,
                &structural_edge_contributions,
                &float_line_clearances,
                text_writing_mode,
            );
            (metrics, Some(placements))
        } else {
            (
                measure_inline_lines(
                    context,
                    layout,
                    &atomic_baseline_ascents,
                    &structural_edge_contributions,
                    &float_line_clearances,
                    text_writing_mode,
                ),
                None,
            )
        };
        let full_height = layout.height() + line_metrics.line_expansion;
        let mut height = line_metrics.clamped_block_size.unwrap_or(full_height);
        if let Some(float_height) = float_height {
            height = height.max(float_height);
        }
        let alignment_block_size = height.max(alignment_float_height);
        let logical_size = Size {
            width,
            height: known_dimensions.height.unwrap_or(height),
        };
        InlineMeasurement {
            size: if vertical {
                logical_size.transpose()
            } else {
                logical_size
            },
            alignment_block_size,
            scrollable_block_size: full_height.max(alignment_block_size),
            show_clamp_marker,
            first_baseline: line_metrics.first_baseline,
            last_baseline: line_metrics.last_baseline,
            has_non_phantom_line: line_metrics.has_non_phantom_line,
            atomic,
            floats,
            percentage_basis,
            line_placements,
        }
    }

    fn atomic_inline_baseline_kind(&self, id: LayoutBoxId) -> Option<AtomicInlineBaseline> {
        let layout_box = &self.boxes[id];
        match layout_box.style.display() {
            // Blink's block layout marks these atomic fragments to use their
            // last baseline. A scrolling inline-block instead forces baseline
            // synthesis from its margin-box edge.
            crate::LayoutDisplay::InlineBlock | crate::LayoutDisplay::InlineListItem => {
                let overflow = layout_box.style.numeric().overflow();
                (overflow.x == taffy::Overflow::Visible && overflow.y == taffy::Overflow::Visible)
                    .then_some(AtomicInlineBaseline::Last)
            }
            // Flex, grid, and table formatting contexts expose their first
            // baseline as the automatic inline-level baseline. Do not apply
            // the inline-block overflow exception to these fragment types.
            crate::LayoutDisplay::InlineFlex
            | crate::LayoutDisplay::InlineGrid
            | crate::LayoutDisplay::InlineTable => Some(AtomicInlineBaseline::First),
            // Replaced and other atomic inline-level boxes synthesize their
            // baseline at the appropriate box edge in the caller.
            _ => None,
        }
    }

    fn break_inline_lines_with_floats(
        &mut self,
        context: &InlineFormattingContext,
        layout: &mut parley::Layout<crate::stylo_to_parley::TextBrush>,
        width: f32,
        child_inputs: LayoutInput,
        block_context: &mut BlockContext<'_>,
        content_offset: Point<f32>,
        floats: &mut Vec<InlineFloatPlacement>,
    ) -> Vec<f32> {
        let wraps = self.boxes[context.root_style]
            .style
            .stylo_computed_values()
            .is_none_or(|computed| {
                computed.get_inherited_text().text_wrap_mode
                    == style::computed_values::text_wrap_mode::T::Wrap
            });
        let mut breaker = layout.break_lines();
        let mut slot = inline_float_slot(block_context, 0.0, None, 0.0);
        let mut clearance = slot.y.max(0.0);
        let mut line_clearances = Vec::new();
        {
            let state = breaker.state_mut();
            state.set_layout_max_advance(width);
            state.set_line_max_advance(slot.width.max(0.0));
            state.set_line_x(slot.x);
            state.set_line_y(f64::from(slot.y));
        }

        while let Some(yield_data) = breaker.break_next() {
            match yield_data {
                YieldData::LineBreak(data) => {
                    // An unbreakable item may overflow a rectangular paragraph,
                    // but a float-reduced slot can have more room below it.
                    // Regular breaks can hang trailing whitespace beyond the
                    // slot; that whitespace alone must not move a fitting line.
                    // Preformatted/nowrap lines deliberately overflow their
                    // available width instead of moving below adjacent floats.
                    let tolerance = width.abs().max(1.0) * f32::EPSILON * 8.0;
                    if wraps
                        && slot.segment_id.is_some()
                        && (data.reason != parley::BreakReason::Regular || slot.width <= 0.0)
                        && data.advance > slot.width.max(0.0) + tolerance
                        && breaker.revert()
                    {
                        slot = inline_float_slot(
                            block_context,
                            data.line_y_start as f32,
                            slot.segment_id,
                            data.advance,
                        );
                        clearance = clearance.max(slot.y);
                        let state = breaker.state_mut();
                        state.set_line_max_advance(slot.width.max(0.0));
                        state.set_line_x(slot.x);
                        state.set_line_y(f64::from(slot.y));
                        continue;
                    }
                    line_clearances.push(clearance);
                    let state = breaker.state_mut();
                    if slot.segment_id.is_some() {
                        let line_y = state.line_y() as f32;
                        slot = inline_float_slot(block_context, line_y, None, 0.0);
                        if slot.y > line_y {
                            clearance = clearance.max(slot.y);
                        }
                        state.set_line_max_advance(slot.width.max(0.0));
                        state.set_line_x(slot.x);
                        state.set_line_y(f64::from(slot.y));
                    } else {
                        state.set_line_x(0.0);
                        state.set_line_max_advance(width);
                    }
                }
                YieldData::MaxHeightExceeded(_) => {}
                YieldData::InlineBoxBreak(data) => {
                    let Some(object) = context.object(data.inline_box_id) else {
                        continue;
                    };
                    if object.role != InlineObjectRole::Float {
                        continue;
                    }
                    let child = object.box_id;
                    let style = self.boxes[child].style.numeric();
                    let clear = style.clear();
                    let direction = match style.float() {
                        taffy::Float::Left => FloatDirection::Left,
                        taffy::Float::Right => FloatDirection::Right,
                        taffy::Float::None => continue,
                    };
                    let margin = style
                        .margin()
                        .resolve_or_zero(child_inputs.parent_size.width, resolve_stylo_calc_value);
                    // All floats receive the space remaining after horizontal
                    // margins, matching Taffy's block-float parent. Replaced
                    // measurement carries this ownership explicitly.
                    let preferred_width = style.size().width;
                    let available_width = if preferred_width.is_min_content() {
                        AvailableSpace::MinContent
                    } else if preferred_width.is_max_content() {
                        AvailableSpace::MaxContent
                    } else {
                        child_inputs
                            .available_space
                            .width
                            .maybe_sub(margin.left + margin.right)
                    };
                    let layout_inputs = LayoutInput {
                        available_space: child_inputs
                            .available_space
                            .map_width(|_| available_width),
                        ..child_inputs
                    };
                    // Floats affect line exclusions without supplying a baseline to the line.
                    let output = self.with_baseline_measurement(false, |world| {
                        world.compute_child_layout(child.to_taffy(), layout_inputs)
                    });
                    let state = breaker.state_mut();
                    let position = block_context.place_floated_box(
                        u64::from(child.to_taffy()),
                        output.size + margin.sum_axes(),
                        state.line_y() as f32,
                        direction,
                        clear,
                        false,
                    );
                    floats.push(InlineFloatPlacement {
                        child,
                        location: Point {
                            x: content_offset.x + position.x + margin.left,
                            y: content_offset.y + position.y + margin.top,
                        },
                        output,
                        order: usize::try_from(data.inline_box_id).unwrap_or(usize::MAX),
                        parent_width: child_inputs.parent_size.width,
                    });
                    let line_y = state.line_y() as f32;
                    slot = inline_float_slot(block_context, line_y, None, 0.0);
                    if slot.y > line_y {
                        clearance = clearance.max(slot.y);
                    }
                    state.set_line_max_advance(slot.width.max(0.0));
                    state.set_line_x(slot.x);
                    state.set_line_y(f64::from(slot.y));
                    state.append_inline_box_to_line(data.advance, 0.0, 0.0);
                }
            }
        }
        breaker.finish();
        line_clearances
    }

    fn position_inline_objects(
        &mut self,
        context: &InlineFormattingContext,
        layout: &parley::Layout<crate::stylo_to_parley::TextBrush>,
        measurement: &InlineMeasurement,
        content_offset: Point<f32>,
        containing_block_size: Size<f32>,
        container_direction: InlineDirection,
    ) {
        for floated in &measurement.floats {
            self.set_inline_child_layout(
                floated.child,
                floated.location,
                &floated.output,
                floated.order,
                floated.parent_width,
            );
        }
        let rtl = layout.is_rtl();
        for (line_index, line) in layout.lines().enumerate() {
            let line_placement = measurement
                .line_placements
                .as_ref()
                .and_then(|placements| placements.get(line_index));
            for (item_index, item) in line.items().enumerate() {
                let PositionedLayoutItem::InlineBox(positioned) = item else {
                    continue;
                };
                let Some(object) = context.object(positioned.id) else {
                    continue;
                };
                let object_index = usize::try_from(positioned.id)
                    .expect("Parley returned an inline object id outside usize");
                let vertical_offset = line_placement
                    .map(|placement| placement.item_offset(item_index))
                    .unwrap_or_default();
                if object.role == InlineObjectRole::OutOfFlow {
                    let style = &self.boxes[object.box_id].style;
                    let inline_level = style.hypothetical_display_is_inline_level();
                    let block_offset = if !inline_level
                        && style.numeric().inset().top.is_auto()
                        && style.numeric().inset().bottom.is_auto()
                        && let Some(placement) = line_placement
                    {
                        let has_preceding_content =
                            placement.first_in_flow_item_index.is_some_and(|index| {
                                if rtl {
                                    index > item_index
                                } else {
                                    index < item_index
                                }
                            });
                        // A hypothetical block starts at the line's block-start,
                        // or after the line when in-flow content precedes it.
                        placement.rect.y
                            + if has_preceding_content {
                                placement.rect.height
                            } else {
                                0.0
                            }
                    } else {
                        positioned.y + vertical_offset
                    };
                    self.boxes[object.box_id].inline_static_position = Some(InlineStaticPosition {
                        owner: self.boxes[object.box_id]
                            .inline_context_owner
                            .unwrap_or_else(|| panic!("out-of-flow IFC object lost its owner")),
                        point: Point {
                            x: content_offset.x + if inline_level { positioned.x } else { 0.0 },
                            y: content_offset.y + block_offset,
                        },
                        inline_level,
                    });
                    continue;
                }
                if object.role == InlineObjectRole::Float {
                    continue;
                }
                if object.role != InlineObjectRole::Atomic {
                    continue;
                }
                let Some(atomic) = &measurement.atomic[object_index] else {
                    continue;
                };
                let inset_offset = relative_atomic_inset_offset(
                    self.boxes[object.box_id].style.numeric().inset(),
                    containing_block_size,
                    container_direction,
                );
                self.set_inline_child_layout(
                    object.box_id,
                    Point {
                        x: content_offset.x + positioned.x + atomic.margins.left + inset_offset.x,
                        y: content_offset.y
                            + positioned.y
                            + atomic.margins.top
                            + vertical_offset
                            + inset_offset.y,
                    },
                    &atomic.output,
                    object_index,
                    measurement.percentage_basis,
                );
            }
        }
    }

    fn set_inline_child_layout(
        &mut self,
        child: LayoutBoxId,
        location: Point<f32>,
        output: &LayoutOutput,
        order: usize,
        parent_width: Option<f32>,
    ) {
        let scrollbar_size = self.get_scrollbar_insets(child.to_taffy()).sum_axes();
        let style = self.boxes[child].style.numeric();
        let padding = style
            .padding()
            .resolve_or_zero(parent_width, resolve_stylo_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_width, resolve_stylo_calc_value);
        let margin = style
            .margin()
            .resolve_or_zero(parent_width, resolve_stylo_calc_value);
        self.boxes[child].unrounded_layout = Layout {
            order: u32::try_from(order).unwrap_or(u32::MAX),
            location,
            size: output.size,
            scrollable_overflow_rect: output.scrollable_overflow_rect,
            scrollbar_size,
            border,
            padding,
            margin,
        };
    }
}

fn inline_float_slot(
    context: &BlockContext<'_>,
    min_y: f32,
    mut after: Option<usize>,
    minimum_width: f32,
) -> taffy::ContentSlot {
    loop {
        let slot = context.find_content_slot(min_y, Clear::None, after);
        if slot.segment_id.is_none() || slot.width >= minimum_width {
            return slot;
        }
        after = slot.segment_id;
    }
}

fn inline_percentage_basis(
    available: AvailableSpace,
    sizing_purpose: SizingPurpose,
) -> Option<f32> {
    available
        .into_option()
        .or_else(|| (sizing_purpose == SizingPurpose::IntrinsicContribution).then_some(0.0))
}

enum AtomicInlineBaseline {
    First,
    Last,
}

#[derive(Clone)]
struct AtomicMeasurement {
    output: LayoutOutput,
    margins: taffy::Rect<f32>,
}

#[derive(Clone)]
struct InlineFloatPlacement {
    child: LayoutBoxId,
    location: Point<f32>,
    output: LayoutOutput,
    order: usize,
    parent_width: Option<f32>,
}

struct InlineMeasurement {
    size: Size<f32>,
    /// Block-end extent of every IFC child used as the single alignment
    /// subject. Unlike `size.height`, this includes non-contained floats
    /// without making them contribute to normal-flow auto height.
    alignment_block_size: f32,
    scrollable_block_size: f32,
    show_clamp_marker: bool,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    has_non_phantom_line: bool,
    atomic: Vec<Option<AtomicMeasurement>>,
    floats: Vec<InlineFloatPlacement>,
    percentage_basis: Option<f32>,
    /// Present only for the accepted `PerformLayout` result. Intrinsic probes
    /// retain the numeric line summary but never allocate final placement
    /// vectors that would immediately be discarded.
    line_placements: Option<Vec<InlineLinePlacement>>,
}

impl InlineMeasurement {
    fn translate_block_axis(&mut self, offset: f32) {
        if offset == 0.0 {
            return;
        }
        if let Some(first_baseline) = &mut self.first_baseline {
            *first_baseline += offset;
        }
        if let Some(last_baseline) = &mut self.last_baseline {
            *last_baseline += offset;
        }
        if let Some(line_placements) = &mut self.line_placements {
            for placement in line_placements {
                placement.translate_block_axis(offset);
            }
        }
        for floated in &mut self.floats {
            floated.location.y += offset;
        }
    }
}

/// Returns the offset for one block-axis alignment subject.
///
/// Taffy's block algorithm applies these same single-subject fallbacks to its
/// numeric children. A Parley IFC is exposed to Taffy as one measured leaf, so
/// its line fragments and child placements must consume the alignment value at
/// this adapter boundary instead. This is the leaf equivalent of Chromium's
/// `AlignBlockContent` plus `BoxFragmentBuilder::MoveChildrenInDirection`, not
/// a post-layout paint translation.
pub(crate) fn single_subject_block_alignment_offset(
    alignment: Option<AlignContent>,
    free_space: f32,
) -> f32 {
    let Some(alignment) = alignment else {
        return 0.0;
    };
    let (mut keyword, safe) = match alignment.keyword {
        AlignContentKeyword::Stretch | AlignContentKeyword::SpaceBetween => {
            (AlignContentKeyword::FlexStart, true)
        }
        AlignContentKeyword::SpaceAround | AlignContentKeyword::SpaceEvenly => {
            (AlignContentKeyword::Center, true)
        }
        keyword => (keyword, alignment.safety == AlignmentSafety::Safe),
    };
    if free_space <= 0.0 && safe {
        keyword = AlignContentKeyword::Start;
    }
    match keyword {
        AlignContentKeyword::Normal
        | AlignContentKeyword::Start
        | AlignContentKeyword::FlexStart
        | AlignContentKeyword::Stretch
        | AlignContentKeyword::SpaceBetween => 0.0,
        AlignContentKeyword::End | AlignContentKeyword::FlexEnd => free_space,
        AlignContentKeyword::Center
        | AlignContentKeyword::SpaceAround
        | AlignContentKeyword::SpaceEvenly => free_space / 2.0,
    }
}

fn empty_inline_context(root_style: LayoutBoxId) -> InlineFormattingContext {
    InlineFormattingContext {
        text: "".into(),
        root_style,
        measurement_layout: Some(parley::Layout::default()),
        upright: None,
        laid_out: None,
        line_clamp: None,
        content_widths: InlineContentWidthsMemo::default(),
        text_spans: Vec::new(),
        source_map: Vec::new(),
        selection: None,
        objects: Vec::new(),
        font_metrics: Vec::new(),
        parent_strut: None,
        uses_quirks_line_height: false,
        root_includes_used_font_metrics: false,
        style_parents: Vec::new(),
        repaint_brushes: None,
        structural_boxes: Vec::new(),
        line_placements: Vec::new(),
        fragments: InlineFragments::default(),
    }
}

fn measure_text(
    text: &str,
    font_size: f32,
    line_height: f32,
    known_dimensions: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
) -> Size<f32> {
    if text.is_empty() {
        return Size {
            width: known_dimensions.width.unwrap_or(0.0),
            height: known_dimensions.height.unwrap_or(0.0),
        };
    }

    let character_width = (font_size * 0.6).max(0.0);
    let collapsed_words = text.split_whitespace().collect::<Vec<_>>();
    let character_count = if collapsed_words.is_empty() {
        1.0
    } else {
        let word_characters = collapsed_words
            .iter()
            .map(|word| word.chars().count())
            .sum::<usize>();
        (word_characters + collapsed_words.len().saturating_sub(1)) as f32
    };
    let natural_width = character_count * character_width;
    let longest_word = collapsed_words
        .iter()
        .map(|word| word.chars().count())
        .max()
        .unwrap_or(0) as f32
        * character_width;
    let width_limit = match available_space.width {
        AvailableSpace::Definite(width) => width.max(0.0),
        AvailableSpace::MinContent => longest_word,
        AvailableSpace::MaxContent => natural_width,
    };
    let measured_width = if width_limit > 0.0 {
        natural_width.min(width_limit)
    } else {
        0.0
    };
    let line_count = if measured_width > 0.0 {
        (natural_width / measured_width).ceil().max(1.0)
    } else {
        1.0
    };

    Size {
        width: known_dimensions.width.unwrap_or(measured_width),
        height: known_dimensions
            .height
            .unwrap_or(line_height.max(0.0) * line_count),
    }
}

#[cfg(test)]
mod cache_storage_tests;

impl<N: Copy + Debug + Eq + Hash> taffy::LayoutContainingBlock for LayoutWorld<N> {
    type OofItemStyle<'a>
        = LayoutStyleView<'a>
    where
        Self: 'a;
    fn get_oof_item_style(&self, node: NodeId) -> Self::OofItemStyle<'_> {
        self.get_core_container_style(node)
    }
    fn get_detailed_layout_info(&self, node: NodeId) -> &taffy::DetailedLayoutInfo<Atom> {
        if self.is_viewport_taffy_node(node) {
            return &taffy::DetailedLayoutInfo::None;
        }
        self.native_grid_details
            .get(&LayoutBoxId::from_taffy(node))
            .unwrap_or(&taffy::DetailedLayoutInfo::None)
    }
    fn get_containing_block_claims(&self, _: NodeId) -> taffy::ContainingBlockClaims {
        // prepare_layout_tree has already attached every positioned box to
        // its CSS containing block. Internal static-position probes retain
        // their original formatting parent. Claim those numeric edges here:
        // bubbling them again would change their coordinate parent while
        // leaving Moli's retained geometry graph unchanged.
        taffy::ContainingBlockClaims::ALL
    }
    // The prepared numeric graph is the browser's retained geometry ownership graph.
    // Taffy's transient hoisted lists would duplicate edges already stored there.
    fn clear_hoisted_children(&mut self, _: NodeId) {}
    fn add_hoisted_children(&mut self, _: NodeId, _: &[NodeId]) {}
}

#[cfg(test)]
mod measurement_tests;

#[cfg(test)]
mod tests {
    use super::{inline_percentage_basis, round_layout_to_css_subpixels};
    use crate::{LayoutBoxKind, LayoutDisplay, LayoutWorld, PaintColor, ResolvedLayoutStyle};
    use style::Atom;
    use taffy::{
        AutoSizeBehavior, AvailableSpace, CoreStyle, Dimension, Layout, LayoutBlockContainer,
        LayoutInput, LengthPercentageAuto, Line, NodeId, Point, RequestedAxis, RoundTree, RunMode,
        Size, SizingMode, SizingPurpose, Style, TraversePartialTree, TraverseTree, WritingMode,
    };

    fn synthetic_block_box(source: u8, style: Style<Atom>) -> crate::LayoutBox<u8> {
        LayoutWorld::new_box(
            Some(source),
            None,
            None,
            format!("block-{source}"),
            None,
            None,
            None,
            LayoutBoxKind::PrincipalBlock,
            ResolvedLayoutStyle::synthetic(LayoutDisplay::Block, style, PaintColor::TRANSPARENT),
            None,
        )
    }

    struct RoundNode {
        children: Vec<NodeId>,
        unrounded: Layout,
        final_layout: Layout,
    }

    struct TestRoundTree(Vec<RoundNode>);

    impl TraversePartialTree for TestRoundTree {
        type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, NodeId>>;

        fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
            self.0[usize::from(parent_node_id)].children.iter().copied()
        }

        fn child_count(&self, parent_node_id: NodeId) -> usize {
            self.0[usize::from(parent_node_id)].children.len()
        }

        fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
            self.0[usize::from(parent_node_id)].children[child_index]
        }
    }

    impl TraverseTree for TestRoundTree {}

    impl RoundTree for TestRoundTree {
        fn is_out_of_flow(&self, _: NodeId) -> bool {
            false
        }
        fn hoisted_child_count(&self, _: NodeId) -> usize {
            0
        }
        fn get_hoisted_child_id(&self, _: NodeId, _: usize) -> NodeId {
            unreachable!()
        }
        fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
            self.0[usize::from(node_id)].unrounded
        }

        fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
            self.0[usize::from(node_id)].final_layout = *layout;
        }
    }

    #[test]
    fn css_subpixel_adapter_preserves_cumulative_edge_rounding() {
        let root = NodeId::new(0);
        let child = NodeId::new(1);
        let layout = |x, width| Layout {
            location: Point { x, y: 0.0 },
            size: Size {
                width,
                height: 10.0,
            },
            ..Layout::with_order(0)
        };
        let mut tree = TestRoundTree(vec![
            RoundNode {
                children: vec![child],
                unrounded: layout(0.2, 100.3),
                final_layout: Layout::with_order(0),
            },
            RoundNode {
                children: Vec::new(),
                unrounded: layout(0.333, 10.333),
                final_layout: Layout::with_order(0),
            },
        ]);

        round_layout_to_css_subpixels(&mut tree, root);

        assert_eq!(tree.0[0].final_layout.location.x, 0.203_125);
        assert_eq!(tree.0[0].final_layout.size.width, 100.296_875);
        assert_eq!(tree.0[1].final_layout.location.x, 0.328_125);
        assert_eq!(tree.0[1].final_layout.size.width, 10.328_125);
    }

    #[test]
    fn intrinsic_inline_percentages_use_a_zero_basis() {
        assert_eq!(
            inline_percentage_basis(
                AvailableSpace::MinContent,
                SizingPurpose::IntrinsicContribution,
            ),
            Some(0.0)
        );
        assert_eq!(
            inline_percentage_basis(
                AvailableSpace::MaxContent,
                SizingPurpose::IntrinsicContribution,
            ),
            Some(0.0)
        );
        assert_eq!(
            inline_percentage_basis(AvailableSpace::Definite(240.0), SizingPurpose::Layout),
            Some(240.0)
        );
        assert_eq!(
            inline_percentage_basis(AvailableSpace::MaxContent, SizingPurpose::Layout),
            None
        );
    }

    #[test]
    fn retained_inline_numeric_output_survives_intrinsic_probes() {
        fn text_world() -> LayoutWorld<u8> {
            let text = "alpha beta gamma delta epsilon zeta eta theta";
            let mut fonts = parley::FontContext::new();
            let mut layouts = parley::LayoutContext::<crate::stylo_to_parley::TextBrush>::new();
            let mut builder = layouts.style_run_builder(&mut fonts, text, 1.0, true);
            let style = builder.push_style(parley::TextStyle::default());
            builder.push_style_run(style, ..);
            let mut inline = super::empty_inline_context(crate::LayoutBoxId::from_index(0));
            inline.measurement_layout = Some(builder.build(text));
            let mut world = LayoutWorld::new(synthetic_block_box(0, Style::default()), false);
            world.boxes[0].style = ResolvedLayoutStyle::from_stylo(
                style::properties::ComputedValues::initial_values_with_font_override(
                    style::properties::style_structs::Font::initial_values(),
                ),
            );
            world.boxes[0]
                .style
                .force_layout_display(LayoutDisplay::Block);
            world.boxes[0].inline_layout = Some(Box::new(inline));
            world.inline_numeric_reuse = Some(Box::new(crate::inline::InlineNumericReuse::new()));
            world
        }
        fn output_signature(
            world: &LayoutWorld<u8>,
        ) -> (
            usize,
            f32,
            f32,
            Vec<crate::inline::InlineLinePlacement>,
            Vec<crate::inline::InlineLineFragment>,
        ) {
            let inline = world.boxes[0].inline_layout.as_ref().unwrap();
            let accepted = inline.laid_out.as_ref().unwrap();
            (
                accepted.len(),
                accepted.width(),
                accepted.height(),
                inline.line_placements.clone(),
                inline.fragments.lines.clone(),
            )
        }

        let mut world = text_world();
        let owner = world.root();
        let inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            sizing_purpose: SizingPurpose::Layout,
            axis: RequestedAxis::Both,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            known_dimensions: Size {
                width: Some(60.0),
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: Some(240.0),
                height: None,
            },
            parent_writing_mode: WritingMode::HorizontalTb,
            available_space: Size {
                width: AvailableSpace::Definite(60.0),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let first = world.compute_inline_formatting_context(owner, inputs, None);
        let accepted = output_signature(&world);
        assert!(
            !accepted.4.is_empty(),
            "the accepted result must contain actual lines"
        );
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);
        world.boxes[0]
            .inline_layout
            .as_mut()
            .unwrap()
            .prepare_for_retention(true);
        world.inline_numeric_reuse.as_mut().unwrap().reset_hits();

        let probe = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_purpose: SizingPurpose::IntrinsicContribution,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: false,
                height: false,
            },
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            ..inputs
        };
        world.compute_inline_formatting_context(owner, probe, None);
        assert_eq!(output_signature(&world), accepted);
        assert!(
            world.boxes[0]
                .inline_layout
                .as_ref()
                .unwrap()
                .measurement_layout
                .is_some()
        );
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);

        let warm = world.compute_inline_formatting_context(owner, inputs, None);
        assert_eq!(warm, first);
        assert_eq!(output_signature(&world), accepted);
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 1);

        // A different final width must replace the key and accepted paragraph,
        // even though the preceding intrinsic probe left scratch lines behind.
        let changed = LayoutInput {
            known_dimensions: Size {
                width: Some(180.0),
                height: None,
            },
            available_space: Size {
                width: AvailableSpace::Definite(180.0),
                height: AvailableSpace::MaxContent,
            },
            ..inputs
        };
        let updated = world.compute_inline_formatting_context(owner, changed, None);
        let mut cold = text_world();
        let cold_output = cold.compute_inline_formatting_context(owner, changed, None);
        assert_eq!(updated, cold_output);
        assert_eq!(output_signature(&world), output_signature(&cold));
        assert_eq!(updated.size.width, 180.0);
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 1);

        // Numeric adapters can override the projected style without replacing
        // its computed owner. Keep the exact same LayoutInput and paragraph;
        // the style key must still reject the previously accepted result.
        let computed = world.boxes[0]
            .style
            .stylo_computed_values()
            .unwrap()
            .clone();
        world.inline_numeric_reuse.as_mut().unwrap().reset_hits();
        let numeric_style = &mut world.boxes[0].style.numeric;
        let size = numeric_style
            .view()
            .size()
            .map_height(|_| Dimension::length(150.0));
        let padding = taffy::Rect {
            top: taffy::LengthPercentage::length(7.0),
            bottom: taffy::LengthPercentage::length(11.0),
            left: taffy::LengthPercentage::length(13.0),
            ..numeric_style.view().padding()
        };
        numeric_style.set_size(size);
        numeric_style.set_padding(padding);
        numeric_style.set_align_content(taffy::AlignContent::END);
        assert!(style::servo_arc::Arc::ptr_eq(
            &computed,
            world.boxes[0].style.stylo_computed_values().unwrap(),
        ));
        let overridden = world.compute_inline_formatting_context(owner, changed, None);
        assert_ne!(overridden, updated);
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);

        let mut cold_override = text_world();
        cold_override.inline_numeric_reuse = None;
        cold_override.boxes[0].style = world.boxes[0].style.clone();
        let cold_overridden = cold_override.compute_inline_formatting_context(owner, changed, None);
        assert_eq!(overridden, cold_overridden);
        assert_eq!(output_signature(&world), output_signature(&cold_override));

        // A scrollbar feedback pass changes the parent's raw width budget.
        // The same known width with absolute/auto sizing still produces the
        // same content constraints, so retain the accepted final paragraph.
        let mut fixed = text_world();
        let raw_narrow = LayoutInput {
            parent_size: Size {
                width: Some(240.0),
                ..changed.parent_size
            },
            available_space: Size {
                width: AvailableSpace::Definite(240.0),
                ..changed.available_space
            },
            ..changed
        };
        let fixed_output = fixed.compute_inline_formatting_context(owner, raw_narrow, None);
        let fixed_signature = output_signature(&fixed);
        assert_eq!(fixed_output.size.width, 180.0);
        fixed.boxes[0]
            .inline_layout
            .as_mut()
            .unwrap()
            .prepare_for_retention(true);
        fixed.inline_numeric_reuse.as_mut().unwrap().reset_hits();

        // Only these two raw widths change; known/definite dimensions and
        // the actual numeric style remain the same for both computations.
        let raw_wide = LayoutInput {
            parent_size: Size {
                width: Some(320.0),
                ..raw_narrow.parent_size
            },
            available_space: Size {
                width: AvailableSpace::Definite(320.0),
                ..raw_narrow.available_space
            },
            ..raw_narrow
        };
        let reused = fixed.compute_inline_formatting_context(owner, raw_wide, None);
        assert_eq!(fixed.inline_numeric_reuse.as_ref().unwrap().hits(), 1);
        assert_eq!(reused, fixed_output);
        assert_eq!(output_signature(&fixed), fixed_signature);

        let mut cold_fixed = text_world();
        cold_fixed.inline_numeric_reuse = None;
        let cold_recomputed = cold_fixed.compute_inline_formatting_context(owner, raw_wide, None);
        assert_eq!(reused, cold_recomputed);
        assert_eq!(output_signature(&fixed), output_signature(&cold_fixed));
    }

    #[test]
    fn repeated_block_measurement_preserves_collapsible_margin_sets() {
        let mut child_style = Style::default();
        child_style.size.height = Dimension::length(10.0);
        child_style.margin.top = LengthPercentageAuto::length(3.0);
        child_style.margin.bottom = LengthPercentageAuto::length(6.0);

        let mut world = LayoutWorld::new(synthetic_block_box(0, Style::default()), false);
        let root = world.root();
        let child = world.allocate(synthetic_block_box(1, child_style));
        world.boxes[root].children.push(child);
        world.boxes[root].layout_children.push(child);
        world.boxes[child].parent = Some(root);
        world.boxes[child].structural_parent = Some(root);
        world.boxes[child].layout_parent = Some(root);

        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            sizing_purpose: SizingPurpose::Layout,
            axis: RequestedAxis::Both,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            known_dimensions: Size {
                width: Some(100.0),
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: Some(100.0),
                height: None,
            },
            parent_writing_mode: WritingMode::HorizontalTb,
            available_space: Size {
                width: AvailableSpace::Definite(100.0),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::TRUE,
        };

        let first = LayoutBlockContainer::compute_block_child_layout(
            &mut world,
            root.to_taffy(),
            inputs,
            None,
        );
        let second = LayoutBlockContainer::compute_block_child_layout(
            &mut world,
            root.to_taffy(),
            inputs,
            None,
        );

        assert_eq!(first.size.height, 10.0);
        assert_eq!(first.top_margin.resolve(), 3.0);
        assert_eq!(first.bottom_margin.resolve(), 6.0);
        assert_eq!(second.top_margin, first.top_margin);
        assert_eq!(second.bottom_margin, first.bottom_margin);
        assert_eq!(
            second.margins_can_collapse_through,
            first.margins_can_collapse_through
        );
    }
}
