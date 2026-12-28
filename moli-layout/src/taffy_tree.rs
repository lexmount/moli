use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    sync::Arc,
};

use parley::{AlignmentOptions, PositionedLayoutItem, YieldData};
use style::Atom;
use taffy::{
    AbsoluteAxis, AlignContent, AlignContentKeyword, AlignmentSafety, AutoSizeBehavior,
    AvailableSpace, AxisStaticPosition, BlockContainerStyle, BlockContext, BlockFormattingContext,
    BlockItemStyle, BoxSizing, CacheTree, Clear, CoreStyle, DetailedGridInfo, Dimension, Display,
    FloatDirection, Layout, LayoutBlockContainer, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, LeafLayoutContext, Line, MaybeMath, MaybeResolve,
    NodeId, Point, ResolveOrZero, RoundTree, RunMode, Size, SizingMode, SizingPurpose, Style,
    TraversePartialTree, TraverseTree, compute_block_layout, compute_cached_layout,
    compute_flexbox_layout, compute_grid_layout, compute_hidden_layout,
    compute_leaf_layout_with_context, compute_leaf_layout_with_definiteness, compute_root_layout,
    round_layout_with_scale_factor,
};

use crate::{
    LAYOUT_SUBPIXELS_PER_CSS_PIXEL, LayoutAnonymousReason, LayoutBoxId, LayoutBoxKind,
    LayoutCapabilityDiagnostic, LayoutError, LayoutWorld, PaintViewport,
    inline::{
        InlineContentWidthsMemo, InlineEdgeContribution, InlineFormattingContext, InlineFragments,
        InlineLinePlacement, InlineMeasurementInputs, InlineNumericInputs, InlineObjectRole,
        break_inline_lines, build_inline_fragments, build_inline_line_placements,
        measure_inline_lines, position_inline_edges, relative_atomic_inset_offset,
        reset_inline_layout_for_probe,
    },
    positioned::{LogicalStaticEdge, StaticSelfAlignment},
    replaced::{AvailableSpaceMargins, ReplacedContext, measure_replaced},
    style::{InlineDirection, LayoutStyleView, resolve_stylo_calc_value},
    table::{compute_table_layout, is_table_root, is_table_structural, prepare_tables},
    world::InlineStaticPosition,
};

mod listbox;
mod measurement;
mod oof;
mod quirks;
pub(crate) mod relayout_scope;
mod subgrid;
use measurement::ContainerTree;
pub(crate) use measurement::{CompleteMeasureCache, MeasuredSizes};
pub(crate) use oof::InlineContainingEdges;

/// Prepared numeric relationships indexed by the current construction boxes.
#[derive(Debug)]
pub(crate) struct NumericTree {
    box_count: usize,
    editing_scope: bool,
    has_vertical: bool,
    floats: Vec<LayoutBoxId>,
    separate_fixed_viewport: bool,
    static_sources: Arc<HashMap<LayoutBoxId, PositionedStaticSource>>,
    static_position_dependents: HashSet<LayoutBoxId>,
    static_placeholder_count: usize,
    adapter_oof_owners: HashSet<LayoutBoxId>,
    inline_oof_producers: HashSet<LayoutBoxId>,
    inline_containing_fragments: HashMap<LayoutBoxId, HashSet<LayoutBoxId>>,
    split_inline_continuations: HashMap<LayoutBoxId, Vec<LayoutBoxId>>,
    table_roots: Vec<LayoutBoxId>,
    grid_roots: Vec<LayoutBoxId>,
    outside_list_markers: Vec<LayoutBoxId>,
    control_contents: Vec<LayoutBoxId>,
}

impl NumericTree {
    /// An admitted scope may replace internal edges while keeping every
    /// outside link. No consumer may use the graph until it covers the world.
    pub(crate) fn invalidate(tree: &mut Option<Self>) {
        if let Some(tree) = tree.as_mut().filter(|t| t.editing_scope) {
            tree.box_count = 0;
        } else {
            *tree = None;
        }
    }

    pub(crate) fn begin_edit<N: Copy + Debug + Eq + Hash>(
        world: &mut LayoutWorld<N>,
        root: LayoutBoxId,
        members: &HashSet<LayoutBoxId>,
    ) {
        let Some(tree) = &mut world.numeric_tree else {
            return;
        };
        tree.editing_scope = !tree.separate_fixed_viewport
            && members.iter().all(|&id| {
                let b = &world.boxes[id];
                !tree.static_position_dependents.contains(&id)
                    && (id == root || !tree.static_sources.contains_key(&id))
                    && !tree.inline_containing_fragments.contains_key(&id)
                    && !tree.split_inline_continuations.contains_key(&id)
                    && b.layout_children
                        .iter()
                        .all(|child| members.contains(child))
                    && !b.outside_list_marker
                    && b.kind != LayoutBoxKind::InlineContinuation
                    && b.element_semantics().is_none_or(|e| e.replaced.is_none())
                    && b.layout_parent.map_or_else(
                        || {
                            b.style.is_absolute_positioned()
                                && (id != root || !b.style.has_auto_inset_axis())
                        },
                        |p| id == root || members.contains(&p),
                    )
                    && (id == root || b.inline_context_owner.is_none_or(|p| members.contains(&p)))
            });
    }

    pub(crate) fn finish_edit(&mut self, changed: bool) -> bool {
        if !std::mem::take(&mut self.editing_scope) {
            return false;
        }
        if changed {
            self.box_count = 0;
        }
        true
    }

    pub(crate) fn forget_owner(&mut self, id: LayoutBoxId) {
        self.inline_oof_producers.remove(&id);
        self.adapter_oof_owners.remove(&id);
    }

    // Local edits admit only horizontal, non-floating members. The
    // external floats and writing modes stay valid until a full rebuild.
    pub(crate) fn allows_inline_edit<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> bool {
        // Only a float in a separate flow root is known to have no
        // influence on this paragraph's line widths.
        !self.has_vertical
            && self.floats.iter().all(|&id| {
                world.boxes[id].layout_parent.is_some_and(|owner| {
                    world.boxes[owner].style.numeric().display() == taffy::Display::FlowRoot
                        && !std::iter::successors(Some(root), |&id| world.boxes[id].parent)
                            .any(|id| id == owner)
                })
            })
    }

    pub(crate) fn covers(&self, box_count: usize) -> bool {
        self.box_count == box_count
    }

    pub(crate) fn positioned_static_placeholders(&self) -> impl Iterator<Item = LayoutBoxId> + '_ {
        self.static_sources
            .values()
            .filter_map(|source| match *source {
                PositionedStaticSource::BlockPlaceholder { placeholder, .. } => Some(placeholder),
                _ => None,
            })
    }

    pub(crate) fn static_placeholder_count(&self) -> usize {
        self.static_placeholder_count
    }
}

/// Numeric cache policy for layout from the viewport root.
pub(crate) enum DocumentLayoutMode {
    Fresh,
    Retained { invalidated: Vec<LayoutBoxId> },
}

pub(crate) struct PreparedWorldLayout {
    pub(crate) reused_tree: bool,
}

impl PreparedWorldLayout {
    /// Clear cached layout for changed boxes and their numeric ancestors.
    pub(crate) fn invalidate_cached_layout_paths<N>(
        &self,
        world: &mut LayoutWorld<N>,
        changed_boxes: &[LayoutBoxId],
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let tree = world.numeric_tree.as_ref().expect("prepared numeric tree");
        if changed_boxes.is_empty() && self.reused_tree {
            return;
        }
        let mut visited = vec![false; world.boxes.len()];
        let mut worklist = changed_boxes.to_vec();
        if !self.reused_tree {
            // A new owner graph can change grid item placement even if
            // the grid container's style and constraint space are unchanged.
            worklist.extend_from_slice(&tree.grid_roots);
            // Rebuilt block probes have no cached static position, even
            // when the formatting container that places them was untouched.
            worklist.extend(tree.positioned_static_placeholders());
        }
        while let Some(id) = worklist.pop() {
            let index = world.boxes.index_of(id);
            if std::mem::replace(&mut visited[index], true) {
                continue;
            }
            world.clear_layout_caches(id);
            worklist.extend(world.boxes[id].layout_parent);
        }
        world.viewport_layout.cache.clear();
        if let Some(layout) = world.fixed_viewport_layout.as_deref_mut() {
            layout.cache.clear();
        }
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
    let preserve_final_layout = reuse_numeric_layout && world.layout_results.is_some();
    reset_numeric_caches(world, reuse_numeric_layout);
    if !preserve_final_layout {
        for layout_box in world.boxes.values_mut() {
            reset_box_geometry(layout_box, reuse_numeric_layout);
        }
    }

    let tree = if let Some(tree) = retained_tree {
        tree
    } else {
        world.grid_layout_outputs.clear();
        world.table_structures.clear();
        rebuild_numeric_tree(world, separate_fixed_viewport)?
    };
    update_viewport_layout_styles(world, viewport);
    prepare_tables(world, &tree.table_roots);
    world.numeric_tree = Some(tree);
    Ok(PreparedWorldLayout { reused_tree })
}

fn reset_numeric_caches<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    reuse_numeric_layout: bool,
) {
    if !reuse_numeric_layout {
        world.inline_static_positions.clear();
        world.inline_containing_edges.clear();
    }
    // A cache hit also reuses the previous tracks and overflow bounds.
    // Taffy produces native line positions when it solves the grid and
    // consumes them in the same pass to place its positioned children.
    world.native_grid_details.clear();
    if !reuse_numeric_layout {
        world.grid_layout_outputs.clear();
        world.clear_all_layout_caches();
    }
    for viewport in std::iter::once(&mut world.viewport_layout)
        .chain(world.fixed_viewport_layout.as_deref_mut())
    {
        viewport.cache.clear();
        viewport.unrounded_layout = Layout::with_order(0);
    }
}

fn reset_box_geometry<N>(layout_box: &mut crate::LayoutBox<N>, preserve_unrounded: bool) {
    if !preserve_unrounded {
        layout_box.unrounded_layout = Layout::with_order(0);
        layout_box.positioning_area.set(None);
    }
    layout_box.final_layout = Layout::with_order(0);
}

/// Discard the first solve's numeric results while keeping its prepared inputs,
/// including the half-width layout borders already resolved for tables.
pub(crate) fn reset_full_numeric_layout<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>) {
    reset_numeric_caches(world, false);
    for layout_box in world.boxes.values_mut() {
        reset_box_geometry(layout_box, false);
        if let Some(inline) = &mut layout_box.inline_layout {
            inline.prepare_for_retention(false);
            inline.content_widths = InlineContentWidthsMemo::default();
        }
    }
}

/// Reconstruct numeric links and static-position placeholders while leaving
/// geometry and caches to the caller.
fn rebuild_numeric_tree<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    separate_fixed_viewport: bool,
) -> Result<NumericTree, LayoutError> {
    for layout_box in world.boxes.values_mut() {
        layout_box.layout_parent = None;
        layout_box.layout_children.clear();
        layout_box.positioned_containing_block = None;
    }
    world.viewport_layout.children.clear();
    world.fixed_viewport_layout = None;
    let mut tree = NumericTree {
        box_count: 0,
        editing_scope: false,
        has_vertical: false,
        floats: Vec::new(),
        separate_fixed_viewport,
        static_sources: Arc::default(),
        static_position_dependents: HashSet::new(),
        static_placeholder_count: 0,
        adapter_oof_owners: HashSet::new(),
        inline_oof_producers: HashSet::new(),
        inline_containing_fragments: HashMap::new(),
        split_inline_continuations: HashMap::new(),
        table_roots: Vec::new(),
        grid_roots: Vec::new(),
        outside_list_markers: Vec::new(),
        control_contents: Vec::new(),
    };
    prepare_layout_tree(world, &mut tree);
    for (&child, &source) in tree.static_sources.iter() {
        tree.static_position_dependents.insert(source.container());
        if matches!(source, PositionedStaticSource::BlockPlaceholder { .. }) {
            tree.static_placeholder_count += 1;
        } else {
            tree.static_position_dependents.insert(child);
        }
    }
    validate_numeric_depth(world)?;
    tree.box_count = world.boxes.len();
    Ok(tree)
}

fn validate_numeric_depth<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
) -> Result<(), LayoutError> {
    // Numeric parents can differ from construction parents. Check the links
    // Taffy will recurse through once, when they are first prepared.
    let stack: Vec<_> = std::iter::once(&world.viewport_layout)
        .chain(world.fixed_viewport_layout.as_deref())
        .flat_map(|viewport| viewport.children.iter().map(|&child| (child, 1)))
        .collect();
    validate_numeric_branch(world, stack)
}

fn validate_numeric_branch<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    mut stack: Vec<(LayoutBoxId, usize)>,
) -> Result<(), LayoutError> {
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
    world.viewport_layout.style = viewport_layout_style((viewport.css_width, viewport.css_height));
    if let Some(layout) = world.fixed_viewport_layout.as_deref_mut() {
        layout.style = viewport_layout_style(viewport.frame_size());
    }
}

fn viewport_layout_style((width, height): (u32, u32)) -> Style<Atom> {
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
        ..Style::default()
    }
}

pub(crate) fn compute_full_numeric_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    viewport: PaintViewport,
) {
    compute_numeric_layout(world, viewport);
    finish_numeric_layout(world);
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

fn finish_numeric_layout<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>) {
    // These owners belong to the numeric graph. The finishing passes need
    // mutable access to the world while they lay out their detached children.
    let tree = world.numeric_tree.as_mut().expect("prepared numeric tree");
    let controls = std::mem::take(&mut tree.control_contents);
    let markers = std::mem::take(&mut tree.outside_list_markers);
    finish_form_control_contents(world, &controls);
    finish_outside_list_markers(world, &markers);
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
    for &marker in &markers {
        round_layout_to_css_subpixels(world, marker.to_taffy());
    }
    let tree = world.numeric_tree.as_mut().expect("prepared numeric tree");
    tree.control_contents = controls;
    tree.outside_list_markers = markers;
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    /// Resolve physical block-flow positions before they are used as OOF anchors.
    fn physicalize_vertical_block_children(
        &mut self,
        parent: LayoutBoxId,
        inputs: LayoutInput,
        output: &mut LayoutOutput,
    ) {
        let parent_box = &self.boxes[parent];
        let Some(block_start_is_right) = parent_box.style.vertical_block_start_is_right() else {
            return;
        };
        if !original_parent_uses_block_layout(self, parent) {
            return;
        }
        let style = parent_box.style.numeric();
        let basis = inputs
            .constraint_space(parent_box.style.writing_mode())
            .margin_padding_percentage_basis();
        let insets = style
            .padding()
            .resolve_or_zero(basis, resolve_stylo_calc_value)
            + style
                .border()
                .resolve_or_zero(basis, resolve_stylo_calc_value);
        let content_left = insets.left;
        let content_right = output.size.width - insets.right;
        let content_top = insets.top;
        let content_bottom = output.size.height - insets.bottom;
        let mut adjusted_locations = Vec::new();
        let direction = parent_box.style.direction();
        let numeric_direction = style.direction();
        let taffy_anchored_right = numeric_direction.is_rtl();
        let mut block_start = if block_start_is_right {
            content_right
        } else {
            content_left
        };
        let mut candidates = output.oof_candidates.as_mut_slice().iter_mut().peekable();
        let writing_mode = parent_box.style.writing_mode();

        for &child in &parent_box.layout_children {
            let child_box = &self.boxes[child];
            let child_style = child_box.style.numeric();
            if child_style.position().is_out_of_flow() {
                if let Some(candidate) = candidates.next_if(|item| item.node == child.to_taffy())
                    && child_box.parent.is_none_or(|source| source == parent)
                {
                    // This is a direct child or its static-position probe.
                    // The preceding margin box supplies the block-axis
                    // position in the physical writing mode.
                    let position = |physical_axis, area, align_self, align_items| {
                        let start = LogicalStaticEdge::Start.physical(
                            writing_mode.is_axis_flow_reversed(physical_axis, numeric_direction),
                        );
                        let align = StaticSelfAlignment {
                            align_self,
                            align_items,
                            flex_wrap: taffy::FlexWrap::NoWrap,
                            child_writing_mode: child_box.style.writing_mode(),
                            child_direction: child_style.direction(),
                            container_writing_mode: writing_mode,
                            container_direction: numeric_direction,
                            physical_axis,
                        }
                        .resolve(start);
                        AxisStaticPosition { area, align }
                    };
                    candidate.static_position = Some(Point {
                        x: position(
                            AbsoluteAxis::Horizontal,
                            Line {
                                start: block_start,
                                end: block_start,
                            },
                            child_style.align_self(),
                            None,
                        ),
                        y: position(
                            AbsoluteAxis::Vertical,
                            Line {
                                start: content_top,
                                end: content_bottom,
                            },
                            child_style.justify_self(),
                            Some(style.justify_items()),
                        ),
                    });
                }
                continue;
            }
            if child_style.display() == Display::None || box_is_effectively_floated(self, child) {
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
            let relative = if child_box.style.position() == crate::LayoutPosition::Relative {
                relative_atomic_inset_offset(
                    child_box.style.numeric().inset(),
                    Size {
                        width: Some(content_right - content_left),
                        height: Some(content_bottom - content_top),
                    },
                    &parent_box.style,
                )
            } else {
                Point::ZERO
            };
            let y = if direction == InlineDirection::Rtl {
                // Mirror the normal-flow inline anchor, while physical top /
                // bottom margins and relative insets retain their own edges.
                content_top + content_bottom + layout.margin.top
                    - layout.margin.bottom
                    - layout.location.y
                    - layout.size.height
                    + 2.0 * relative.y
            } else {
                layout.location.y
            };
            let x = physical_anchor + (layout.location.x - taffy_anchor);
            block_start = if block_start_is_right {
                x - relative.x - layout.margin.left
            } else {
                x - relative.x + layout.size.width + layout.margin.right
            };
            adjusted_locations.push((child, Point { x, y }));
        }
        for (child, location) in adjusted_locations {
            let mut layout = self.boxes[child].unrounded_layout;
            layout.location = location;
            self.set_unrounded_layout(child.to_taffy(), &layout);
        }
    }
}

/// Quantize final browser geometry to CSS layout subpixels.
fn round_layout_to_css_subpixels(tree: &mut impl RoundTree, root: NodeId) {
    round_layout_with_scale_factor(tree, root, LAYOUT_SUBPIXELS_PER_CSS_PIXEL);
}

fn order_numeric_children<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    tree: &mut NumericTree,
    id: LayoutBoxId,
) {
    let display = world.boxes[id].style.display();
    if display.is_grid_container() {
        tree.grid_roots.push(id);
    }
    if !display.is_flex_container() && !display.is_grid_container() {
        return;
    }
    let mut children = std::mem::take(&mut world.boxes[id].layout_children);
    children.sort_by_key(|child| world.boxes[*child].style.order());
    world.boxes[id].layout_children = children;
}

fn numeric_parent<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    tree: &mut NumericTree,
    id: LayoutBoxId,
    original_parent: LayoutBoxId,
    positioned_parent: Option<LayoutBoxId>,
) -> Option<LayoutBoxId> {
    let item = &world.boxes[id];
    let inline_owner = item.inline_context_owner;
    let is_flattened = item.inline_flattened;
    let is_positioned = item.style.is_absolute_positioned() || item.style.is_fixed_positioned();
    let layout_parent = if world.boxes[id].outside_list_marker {
        nearest_list_item_ancestor(world, Some(original_parent))
    } else if inline_owner.is_some() && (is_flattened || !is_positioned) {
        // Floats leave normal flow, but their placement and final rounding
        // are still owned by the IFC that consumed their inline item. Only
        // absolute/fixed descendants bypass that owner for a containing
        // block selected from the construction tree.
        inline_owner
    } else if is_positioned {
        positioned_parent
    } else {
        Some(original_parent)
    };
    if is_positioned {
        if let Some(owner) = inline_owner
            && world.boxes[id].style.has_auto_inset_axis()
        {
            tree.inline_oof_producers.insert(owner);
        }
        if let Some(owner) = layout_parent
            && (world.boxes[owner].inline_formatting_context
                || is_table_root(world.boxes[owner].kind))
        {
            tree.adapter_oof_owners.insert(owner);
        }
    }
    layout_parent
}

/// Called after inline preparation establishes the new flattened owners.
/// The boundary itself keeps its incoming edge, including its place in a flex
/// or grid parent's ordered children. Never append into an outside parent's list.
pub(crate) fn reconnect_scope<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
) -> Result<(), LayoutError> {
    if world
        .numeric_tree
        .as_ref()
        .is_none_or(|t| t.covers(world.len()))
    {
        return Ok(());
    }
    let mut tree = world.numeric_tree.take().unwrap();
    if relink_children(world, &mut tree, root, members) {
        let depth = std::iter::successors(world.boxes[root].layout_parent, |&id| {
            world.boxes[id].layout_parent
        })
        .count();
        let mut branches = vec![(root, depth + 1)];
        branches.extend(
            world
                .viewport_layout
                .children
                .iter()
                .filter(|&&id| id != root && members.contains(&id))
                .map(|&id| (id, 1)),
        );
        validate_numeric_branch(world, branches)?;
        tree.box_count = world.boxes.len();
        world.numeric_tree = Some(tree);
    } else if tree.static_placeholder_count != 0 {
        // A full rebuild creates new probes. Retire the old numeric-only boxes.
        world.compact_reachable();
    }
    Ok(())
}

/// Hoisted children still follow formatting pre-order. Numeric ancestors
/// alone cannot identify where a newly positioned descendant belongs.
fn formatting_order_index<N: Copy + Debug + Eq + Hash>(
    boxes: &crate::world::LayoutBoxes<N>,
    siblings: &[LayoutBoxId],
    root: LayoutBoxId,
) -> Option<usize> {
    let path = |mut child: LayoutBoxId| {
        // Numeric-only probes have no formatting path.
        if boxes[child].parent.is_none() && boxes[child].source.is_none() {
            return None;
        }
        let mut path = Vec::new();
        while let Some(parent) = boxes[child].parent {
            path.push(boxes[parent].children.iter().position(|&id| id == child)?);
            child = parent;
        }
        path.reverse();
        Some(path)
    };
    let boundary = path(root)?;
    let mut low = 0;
    let mut high = siblings.len();
    while low < high {
        let mid = low + (high - low) / 2;
        if path(siblings[mid])? <= boundary {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    Some(low)
}

fn relink_children<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    tree: &mut NumericTree,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
) -> bool {
    // If a new edge escapes, the full builder below the caller reconstructs
    // the graph. The original, still published screen is independent.
    let item = &world.boxes[root];
    if item.layout_parent.is_none() {
        // A missing edge can also mean the box changed roles. For example,
        // closing a still-visible popover can move it back under an ancestor.
        let Some(parent) = item.parent else {
            return false;
        };
        if !item.style.is_absolute_positioned()
            || positioned_containing_block(world, root, parent).is_some()
            || !world.viewport_layout.children.contains(&root)
        {
            return false;
        }
    }
    for &id in members {
        tree.forget_owner(id);
        world.boxes[id].layout_children.clear();
    }
    // Positioned descendants attached to the viewport form one contiguous
    // run in formatting pre-order, even when other scopes also contribute.
    let mut viewport_children = Vec::new();
    let mut pending = world.boxes[root].children.clone();
    pending.reverse();
    while let Some(id) = pending.pop() {
        let b = &world.boxes[id];
        pending.extend(b.children.iter().rev().copied());
        let Some(parent) = b.parent else { return false };
        if b.kind == LayoutBoxKind::InlineContinuation
            || b.outside_list_marker
            || b.inline_context_owner
                .is_some_and(|owner| !members.contains(&owner))
        {
            return false;
        }
        let cb = if b.style.is_absolute_positioned() {
            let cb = positioned_containing_block(world, id, parent);
            if cb.is_some_and(|id| !members.contains(&id) || world.boxes[id].inline_flattened)
                || (cb != Some(parent)
                    && b.style.has_auto_inset_axis()
                    && b.inline_context_owner.is_none())
            {
                return false;
            }
            cb
        } else {
            None
        };
        let owner = numeric_parent(world, tree, id, parent, cb);
        if owner.is_some_and(|p| !members.contains(&p)) {
            return false;
        }
        let flattened = b.inline_flattened;
        world.boxes[id].layout_parent = owner;
        world.boxes[id].positioned_containing_block = cb;
        if !flattened {
            if let Some(owner) = owner {
                world.boxes[owner].layout_children.push(id);
            } else {
                viewport_children.push(id);
            }
        }
    }
    let viewport = &mut world.viewport_layout.children;
    viewport.retain(|&id| world.boxes.get(id).is_some() && (id == root || !members.contains(&id)));
    if !viewport_children.is_empty() {
        let Some(at) = formatting_order_index(&world.boxes, viewport, root) else {
            return false;
        };
        viewport.splice(at..at, viewport_children);
    }
    tree.grid_roots
        .retain(|id| world.boxes.get(*id).is_some() && !members.contains(id));
    for &id in members {
        order_numeric_children(world, tree, id);
        let parent = crate::overflow::overflow_parent(world, id);
        if let Some(results) = &mut world.layout_results {
            results.observe_parent(id, parent);
        }
    }
    true
}

fn prepare_layout_tree<N>(world: &mut LayoutWorld<N>, tree: &mut NumericTree)
where
    N: Copy + Debug + Eq + Hash,
{
    let mut table_children = Vec::new();
    let mut split_inlines = None;
    let root = world.root;
    world.viewport_layout.children.push(root);
    if is_table_root(world.boxes[root].kind) {
        tree.table_roots.push(root);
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
            tree.table_roots.push(id);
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
        let positioned_containing_block = positioned_containing_block(world, id, original_parent)
            .map(|cb| continuation_principal(world, &world.boxes[cb]).unwrap_or(cb));
        let inline_containing_owner = positioned_containing_block.and_then(|cb| {
            let containing_box = &world.boxes[cb];
            let producer = containing_box
                .inline_context_owner
                .filter(|_| containing_box.inline_flattened)?;
            let fragments = tree
                .inline_containing_fragments
                .entry(producer)
                .or_default();
            if fragments.insert(cb)
                && world.boxes[producer].anonymous_reason
                    == Some(LayoutAnonymousReason::MixedFlowInlineRun)
                && let Some(continuations) = split_inlines
                    .get_or_insert_with(|| split_inline_fragments(world))
                    .get(&cb)
            {
                for &fragment in continuations {
                    if let Some(owner) = world.boxes[fragment].inline_context_owner {
                        tree.inline_containing_fragments
                            .entry(owner)
                            .or_default()
                            .insert(fragment);
                        tree.static_position_dependents.insert(owner);
                    }
                }
                tree.static_position_dependents.insert(producer);
                tree.split_inline_continuations
                    .insert(cb, continuations.clone());
            }
            if tree.split_inline_continuations.contains_key(&cb) {
                // The inline runs and promoted blocks are siblings. Resolve
                // positioning when their common formatting block completes.
                world.boxes[producer].layout_parent
            } else {
                Some(producer)
            }
        });
        let layout_parent = numeric_parent(
            world,
            tree,
            id,
            original_parent,
            inline_containing_owner.or(positioned_containing_block),
        );
        let parent_kind = world.boxes[original_parent].kind;
        let needs_static_position = is_positioned
            && !layout_box.style.is_in_top_layer()
            && (layout_parent != Some(original_parent) || is_table_root(parent_kind))
            && world.boxes[id].style.has_auto_inset_axis()
            && inline_owner.is_none();
        if needs_static_position {
            let static_sources =
                Arc::get_mut(&mut tree.static_sources).expect("preparing a new numeric tree");

            if world.boxes[original_parent]
                .style
                .display()
                .is_flex_container()
            {
                static_sources.insert(
                    id,
                    PositionedStaticSource::FlexContainer {
                        container: original_parent,
                    },
                );
            } else if world.boxes[original_parent]
                .style
                .display()
                .is_grid_container()
            {
                static_sources.insert(
                    id,
                    PositionedStaticSource::GridContainer {
                        container: original_parent,
                    },
                );
            } else if is_table_root(parent_kind) || is_table_structural(parent_kind) {
                static_sources.insert(
                    id,
                    PositionedStaticSource::TablePart {
                        container: original_parent,
                    },
                );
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
                static_sources.insert(
                    id,
                    PositionedStaticSource::BlockPlaceholder {
                        placeholder,
                        container: original_parent,
                    },
                );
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
            } else if is_fixed && tree.separate_fixed_viewport {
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
    let mut results = world.layout_results.take();
    for parent_index in 0..world.boxes.len() {
        // All numeric parents (including table parts and probes) are final
        // here. Observe changed edges during the existing child-order pass.
        if let Some(results) = &mut results {
            let id = world.boxes.id_at(parent_index);
            results.observe_parent(id, crate::overflow::overflow_parent(world, id));
        }
        let item = &world.boxes[parent_index];
        if world.inline_numeric_reuse.is_some() {
            tree.has_vertical |= !item.style.uses_horizontal_writing_mode();
            if item.style.is_floated() {
                tree.floats.push(world.boxes.id_at(parent_index));
            }
        }
        if item.outside_list_marker {
            tree.outside_list_markers
                .push(world.boxes.id_at(parent_index));
        }
        if item.is_form_control_content() && item.kind == LayoutBoxKind::AnonymousBlock {
            tree.control_contents.push(world.boxes.id_at(parent_index));
        }
        order_numeric_children(world, tree, world.boxes.id_at(parent_index));
    }
    world.layout_results = results;
    // The table adapter consumes parts in box-tree order after the wrapper's
    // ordinary numeric children (for example its positioned descendants).
    for (table, child) in table_children {
        world.boxes[table].layout_children.push(child);
    }
}

fn split_inline_fragments<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
) -> HashMap<LayoutBoxId, Vec<LayoutBoxId>> {
    let mut continuations = HashMap::<_, Vec<_>>::new();
    for (id, item, _) in world.boxes_in_tree_order() {
        if let Some(principal) = continuation_principal(world, item) {
            continuations.entry(principal).or_default().push(id);
        }
    }
    continuations
}

fn continuation_principal<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    item: &crate::LayoutBox<N>,
) -> Option<LayoutBoxId> {
    if item.kind != LayoutBoxKind::InlineContinuation {
        return None;
    }
    world.source_mapping.get(&item.owner?).copied()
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
        && old.style.is_in_top_layer() == replacement.style.is_in_top_layer()
        && old.style.order() == replacement.style.order()
        && old.style.is_floated() == replacement.style.is_floated()
        && old.style.uses_horizontal_writing_mode()
            == replacement.style.uses_horizontal_writing_mode()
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
    parent.is_select_listbox()
        || (!parent.inline_formatting_context
            && !parent.style.display().is_flex_container()
            && !parent.style.display().is_grid_container()
            && !matches!(
                parent.kind,
                LayoutBoxKind::TableWrapper
                    | LayoutBoxKind::InlineTableWrapper
                    | LayoutBoxKind::AnonymousTableWrapper
            ))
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
            percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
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

fn finish_form_control_contents<N>(world: &mut LayoutWorld<N>, contents: &[LayoutBoxId])
where
    N: Copy + Debug + Eq + Hash,
{
    for &content in contents {
        let Some(control) = world.boxes[content].layout_parent else {
            continue;
        };
        let control_layout = world.boxes[control].unrounded_layout;
        let parent_writing_mode = world.boxes[control].style.writing_mode();
        let left = control_layout.border.left + control_layout.padding.left;
        let top = control_layout.border.top + control_layout.padding.top;
        let width = control_layout.content_box_width().max(0.0);
        let height = control_layout.content_box_height().max(0.0);
        // Shape a single line in inline coordinates. A vertical field
        // maps the same line to its physical inline axis in project_box.
        let vertical = world.boxes[content].is_vertical_text_field_content();
        let label_width = if vertical { height } else { width };
        let inputs = LayoutInput {
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: Some(label_width),
                height: None,
            },
            percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
            parent_writing_mode,
            available_space: Size {
                width: AvailableSpace::Definite(label_width),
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
        let location = if world.boxes[content].is_text_field_content() {
            let offset = world.boxes[content]
                .inline_layout
                .as_ref()
                .and_then(|context| context.offset_from_editor_center())
                .unwrap_or(-output.size.height * 0.5);
            if vertical {
                Point {
                    x: left + width * 0.5 - offset,
                    y: top,
                }
            } else {
                Point {
                    x: left,
                    y: top + height * 0.5 + offset,
                }
            }
        } else {
            let y = if world.boxes[control].is_text_area() {
                top
            } else {
                ((control_layout.size.height - output.size.height) * 0.5).max(top)
            };
            Point { x: left, y }
        };
        world.set_inline_child_layout(
            content,
            location,
            &output,
            world.boxes.index_of(content),
            Some(label_width),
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

/// The top layer is laid out alongside the document root. The viewport
/// node supplies the initial containing block for absolute positioning
/// and the fixed positioning area for fixed boxes.
fn positioned_containing_block<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    parent: LayoutBoxId,
) -> Option<LayoutBoxId> {
    let style = &world.boxes[id].style;
    if style.is_in_top_layer() {
        None
    } else if style.is_fixed_positioned() {
        nearest_fixed_containing_block(world, Some(parent))
    } else if style.is_absolute_positioned() {
        nearest_positioned_ancestor(world, Some(parent))
    } else {
        None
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
        if world.boxes[id].style.is_in_top_layer() {
            return None;
        }
        candidate = world.boxes[id].structural_parent;
    }
    None
}

#[derive(Clone, Copy, Debug)]
enum PositionedStaticSource {
    /// A block formatting context computes the hypothetical position through
    /// a zero-sized out-of-flow probe in the original formatting parent.
    BlockPlaceholder {
        placeholder: LayoutBoxId,
        container: LayoutBoxId,
    },
    /// Flex contributes a static alignment area even
    /// when the flex container is not the child's absolute containing block.
    FlexContainer { container: LayoutBoxId },
    /// A grid's content edges establish the static alignment area of a hoisted child.
    GridContainer { container: LayoutBoxId },
    /// A positioned child of a table structural part uses that part's flow start.
    TablePart { container: LayoutBoxId },
}

impl PositionedStaticSource {
    fn container(self) -> LayoutBoxId {
        match self {
            Self::BlockPlaceholder { container, .. }
            | Self::FlexContainer { container }
            | Self::GridContainer { container }
            | Self::TablePart { container } => container,
        }
    }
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
                self.record_numeric_layout_touch(id, crate::world::NumericWrite::Unrounded);
            }
            self.boxes[id].unrounded_layout = *layout;
        }
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_child_layout_with_measurements(node_id, inputs, None)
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

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    pub(crate) fn compute_child_layout_with_measurements(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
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
            known_dimensions_are_definite: resolved_width_inputs
                .inputs
                .known_dimensions_are_definite,
            ..inputs
        };
        if self.is_viewport_taffy_node(node_id) {
            return compute_cached_layout(self, node_id, inputs, |world, node_id, inputs| {
                let mut output = compute_block_layout(world, node_id, inputs, None);
                if inputs.run_mode == RunMode::PerformLayout {
                    world.complete_oof_layout(node_id, inputs, &mut output);
                }
                output
            });
        }
        if self.should_hide(node_id, inputs) {
            return compute_hidden_layout(self, node_id);
        }
        if measured_sizes.is_some() {
            // A cached result cannot replay the writes of its descendants.
            return self.compute_child_layout_uncached(node_id, inputs, None, measured_sizes);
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
            let output = self.compute_child_layout_uncached(node_id, inputs, None, None);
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
            world.compute_child_layout_uncached(node_id, inputs, None, None)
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
            let cached = self.cached_numeric_layout(id, *inputs);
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
                self.note_retained_cache_access(id, false);
                // A cache miss may rebuild inline fragments without changing
                // the outer numeric rectangle, so final-layout stores are also
                // first-class overflow dependencies.
                self.record_numeric_layout_touch(id, crate::world::NumericWrite::Cache);
                relayout_scope::observe_boundary_layout(self, id, inputs, &output);
            }
            let key = self.numeric_cache_key(id, *inputs);
            self.numeric_cache_mut(id).store(&key, output);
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
        if let Some(viewport) = self.viewport_layout_for_node(child_node_id) {
            return LayoutStyleView::explicit(&viewport.style);
        }
        let child_id = LayoutBoxId::from_taffy(child_node_id);
        let child = &self.boxes[child_id];
        let style = child.style.numeric();
        if child.style.uses_horizontal_writing_mode() {
            return style;
        }
        // The width of an orthogonal paragraph comes from its stack of
        // columns. Ask block layout to measure it before assigning a stretch
        // width. Explicit stretch (including the parent's justify-items)
        // still wins. Flex and grid supply their own constraints.
        let Some(parent) = child.layout_parent else {
            return style;
        };
        let parent = &self.boxes[parent].style;
        let align = style
            .justify_self()
            .unwrap_or_else(|| parent.numeric().justify_items());
        if parent.uses_horizontal_writing_mode()
            && child
                .inline_layout
                .as_ref()
                .is_some_and(|c| !c.text_mode.is_horizontal())
            && !style.position().is_out_of_flow()
            && !box_is_effectively_floated(self, child_id)
            && align != taffy::AlignSelf::STRETCH
        {
            style.fit_auto_width()
        } else {
            style
        }
    }

    fn get_inherited_block_percentage_resolution_height(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<f32> {
        self.inherited_percentage_height_for_children(node_id, inputs)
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
        self.compute_block_child_layout_with_measurements(node_id, inputs, block_context, None)
    }
}

fn block_ignores_parent_width<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
) -> bool {
    let item = &world.boxes[id];
    if item.inline_formatting_context
        || item.is_replaced()
        || item.style.has_deferred_intrinsic_sizing()
        || !item.style.uses_horizontal_writing_mode()
        || item.style.is_out_of_flow()
        || item.style.is_floated()
        || !matches!(
            item.kind,
            LayoutBoxKind::PrincipalBlock
                | LayoutBoxKind::PrincipalFlowRoot
                | LayoutBoxKind::PrincipalFlex
                | LayoutBoxKind::PrincipalGrid
        )
        || !item
            .layout_parent
            .is_some_and(|parent| original_parent_uses_block_layout(world, parent))
    {
        return false;
    }
    // Descendants resolve percentages against this block's own content box.
    // Shared floats can also consume or modify the ancestor's block context.
    // Only retained trees collect float and writing-mode information. Avoid
    // inspecting individual children here, including on a cache hit.
    if (!item.children.is_empty() || !item.layout_children.is_empty())
        && !(world.inline_numeric_reuse.is_some()
            && world.numeric_tree.as_ref().is_some_and(|tree| {
                tree.covers(world.boxes.len())
                    && tree.floats.is_empty()
                    && !tree.has_vertical
                    && tree.static_sources.is_empty()
                    && tree.table_roots.is_empty()
            }))
    {
        return false;
    }
    let style = item.style.numeric();
    // Only the inline basis is redundant. The block's own height can
    // depend on its contents or on the parent height, which stays in the key.
    relayout_scope::has_fixed_width(&style)
        && [
            style.padding().map(Dimension::from),
            style.border().map(Dimension::from),
            style.margin().map(Dimension::from),
        ]
        .into_iter()
        .all(|edges| {
            [edges.left, edges.right, edges.top, edges.bottom]
                .into_iter()
                .all(|value| !value.may_have_percentage_dependence())
        })
}

impl<N: Copy + Debug + Eq + Hash> LayoutWorld<N> {
    fn compute_block_child_layout_with_measurements(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
        measured_sizes: Option<&mut MeasuredSizes>,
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
            return self.compute_child_layout_uncached(
                node_id,
                inputs,
                block_context,
                measured_sizes,
            );
        }
        compute_cached_layout(self, node_id, inputs, |world, node_id, inputs| {
            world.compute_child_layout_uncached(node_id, inputs, block_context, None)
        })
    }

    fn cached_numeric_layout(
        &mut self,
        id: LayoutBoxId,
        inputs: LayoutInput,
    ) -> Option<LayoutOutput> {
        // A discarded box or a first visit has no slot. Check this before
        // consulting the box's style or its layout parent.
        let slot = self.numeric_cache_index(id)?;
        let key = self.numeric_cache_key(id, inputs);
        self.box_caches.get_mut(slot)?.get(&key)
    }

    // A block parent positions both ordinary blocks and independent formatting
    // contexts. Normalize only Taffy's final cache key so sizing, layout and
    // relayout boundary snapshots all receive the original constraints.
    fn numeric_cache_key(&self, id: LayoutBoxId, mut inputs: LayoutInput) -> LayoutInput {
        if inputs.run_mode == RunMode::PerformLayout
            && inputs.parent_writing_mode.is_horizontal()
            && inputs.known_dimensions.width.is_some()
            && block_ignores_parent_width(self, id)
        {
            inputs.parent_size.width = None;
        }
        inputs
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
        let output = crate::grid::GridLayoutOutput::new(
            &layout_box.style.numeric(),
            &detailed_grid_info,
            expose_to_cssom,
        );
        self.grid_layout_outputs.insert(id, output);
        // The native OOF pass needs these positions even when the browser's
        // CSSOM projection deliberately retains the computed track value.
        self.native_grid_details.insert(
            id,
            taffy::DetailedLayoutInfo::Grid(Box::new(detailed_grid_info)),
        );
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
        let old = self.boxes[id].final_layout;
        if old != *layout {
            self.record_numeric_layout_touch(id, crate::world::NumericWrite::Final);
            self.boxes[id].final_layout = *layout;
            if self.boxes[id].element_semantics().and_then(|s| s.replaced)
                == Some(crate::LayoutReplacedKind::Svg)
                && (old.size != layout.size
                    || old.border != layout.border
                    || old.padding != layout.padding)
            {
                self.svg_viewport_changed(id);
            }
        }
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
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        debug_assert_eq!(inputs.run_mode, RunMode::ComputeSize);
        let outermost = measured_sizes.is_none() && self.complete_measurements.is_none();
        if outermost {
            self.complete_measurements = Some(Default::default());
        }
        let output = self.with_baseline_measurement(true, |world| {
            world.compute_child_layout_with_measurements(node_id, inputs, measured_sizes)
        });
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
            return self.compute_child_layout_uncached(id.to_taffy(), inputs, None, None);
        };
        if let Some(output) = measurements
            .get_mut(&id)
            .and_then(|cache| cache.get(inputs))
        {
            return output;
        }
        // Calls with a live block context use compute_block_child_layout.
        let output = self.compute_child_layout_uncached(id.to_taffy(), inputs, None, None);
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
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        #[cfg(test)]
        {
            self.uncached_layout_calls += 1;
        }
        let accepting_layout =
            inputs.run_mode == RunMode::PerformLayout && measured_sizes.is_none();
        let mut output =
            self.compute_child_layout_for_box(node_id, inputs, block_context, measured_sizes);
        if accepting_layout {
            self.complete_oof_layout(node_id, inputs, &mut output);
        }
        output
    }

    fn compute_child_layout_for_box(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_context: Option<&mut BlockContext<'_>>,
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        let id = LayoutBoxId::from_taffy(node_id);
        let layout_box = &self.boxes[id];
        let kind = layout_box.kind;
        let display = layout_box.style.display();
        let inline_formatting_context = layout_box.inline_formatting_context;
        if layout_box.is_select_listbox() {
            return self.compute_listbox_layout(id, inputs);
        }
        if layout_box.is_replaced() {
            return self.compute_leaf(id, inputs);
        }
        let needs_complete_measurement = self.measure_baselines || measured_sizes.is_some();
        let inputs = if let Some(axes) = layout_box.size_containment_axes() {
            let contains_requested_axes = match inputs.axis {
                taffy::RequestedAxis::Horizontal => axes.width,
                taffy::RequestedAxis::Vertical => axes.height,
                taffy::RequestedAxis::Both => axes.width && axes.height,
            };
            if inputs.run_mode == RunMode::ComputeSize
                && !needs_complete_measurement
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
            return self.compute_inline_formatting_context(
                id,
                inputs,
                block_context,
                measured_sizes,
            );
        }

        let full_measurement =
            needs_complete_measurement && inputs.run_mode == RunMode::ComputeSize;
        if display.is_grid_container() {
            return self.layout_grid(id, inputs, full_measurement, measured_sizes);
        }

        // Pseudo elements retain their own box kind. Dispatch by computed
        // display so they use the same algorithm as principal boxes.
        if display.is_flex_container() {
            return ContainerTree::layout_items(self, id, inputs, full_measurement, measured_sizes);
        }
        if full_measurement && !kind.is_table_wrapper() {
            let mut tree = ContainerTree::new(self, measured_sizes);
            let full_inputs = LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            };
            return compute_block_layout(&mut tree, node_id, full_inputs, block_context);
        }

        if kind.is_table_wrapper() {
            // Isolate temporary cell styles and percentage height bases.
            let outer_measurements = self.complete_measurements.take();
            let output = compute_table_layout(self, id, inputs, measured_sizes);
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

    fn compute_replaced_size(
        &self,
        id: LayoutBoxId,
        inputs: LayoutInput,
        context: ReplacedContext,
    ) -> Size<f32> {
        let layout_box = &self.boxes[id];
        let style = layout_box.style.numeric();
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
        let available_space_margins = if parent_is_flex {
            AvailableSpaceMargins::Flex
        } else if parent_is_grid && inputs.axis == taffy::RequestedAxis::Both {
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
        measure_replaced(
            inputs.known_dimensions,
            inputs.parent_size,
            inputs.available_space,
            available_space_margins,
            &context,
            layout_box.resolved_aspect_ratio(),
            &style,
            layout_box.style.writing_mode(),
            inputs.sizing_mode,
            inputs.axis,
        )
    }

    fn compute_leaf(&mut self, id: LayoutBoxId, inputs: LayoutInput) -> LayoutOutput {
        let layout_box = &self.boxes[id];
        if let Some(context) = layout_box.replaced_context {
            let size = self.compute_replaced_size(id, inputs, context);
            return LayoutOutput::from_sizes(size, size);
        }

        let context = LeafLayoutContext::new(
            layout_box.style.writing_mode(),
            layout_box.resolved_aspect_ratio(),
            taffy::Rect::ZERO,
        );
        compute_leaf_layout_with_context(
            inputs,
            &layout_box.style.numeric(),
            context,
            resolve_stylo_calc_value,
            |known_dimensions, available_space| {
                if let Some(text) = layout_box.text.as_deref() {
                    measure_text(
                        text,
                        layout_box.style.font_size(),
                        layout_box.style.line_height(),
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
        block_context: Option<&mut BlockContext<'_>>,
        measured_sizes: Option<&mut MeasuredSizes>,
    ) -> LayoutOutput {
        let writing_mode = self.boxes[id].style.writing_mode();
        let resolved_aspect_ratio = self.boxes[id].resolved_aspect_ratio();
        let is_floated = box_is_effectively_floated(self, id);
        let alignment = self.boxes[id].style.text_align();
        let final_layout_requested =
            inputs.run_mode == RunMode::PerformLayout && measured_sizes.is_none();
        let numeric_inputs = (self.inline_numeric_reuse.is_some()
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
        let needs_inline_child_sizes = measured_sizes.is_some()
            && self.boxes[id]
                .inline_layout
                .as_ref()
                .is_some_and(|context| !context.objects.is_empty());
        // A fixed-size leaf can skip its measure callback. Baselines and
        // inline child sizes need that callback, while the original inputs
        // keep Parley on its measurement path.
        let leaf_inputs = if (self.measure_baselines || needs_inline_child_sizes)
            && inputs.run_mode == RunMode::ComputeSize
        {
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                ..inputs
            }
        } else {
            inputs
        };
        let mut inline_context = self.boxes[id]
            .inline_layout
            .take()
            .unwrap_or_else(|| Box::new(empty_inline_context(id)));
        let text_mode = inline_context.text_mode;
        // Reuse one mutable Parley paragraph throughout the ordinary
        // intrinsic -> final sequence. A later intrinsic probe clones lazily
        // from the accepted result, and only if Taffy actually invokes the
        // measure callback, so paint never observes probe line breaks.
        let mut text_layout = inline_context.measurement_layout.take();
        let final_reuses_accepted_layout = final_layout_requested && text_layout.is_none();
        if final_reuses_accepted_layout {
            text_layout = inline_context.laid_out.take();
        }
        let mut content_widths = std::mem::take(&mut inline_context.content_widths);
        let mut measurement: Option<InlineMeasurement> = None;
        let context =
            LeafLayoutContext::new(writing_mode, resolved_aspect_ratio, taffy::Rect::ZERO);
        let (mut output, definite_size) = compute_leaf_layout_with_definiteness(
            leaf_inputs,
            &style,
            context,
            resolve_stylo_calc_value,
            |known_dimensions, available_space, definite_content_size| {
                // Taffy's known dimensions describe the border box, while
                // this callback measures Parley's content box. For fixed axes,
                // use the content space already resolved by the leaf adapter
                // so padding and borders do not widen line breaks.
                let known_dimensions = known_dimensions
                    .zip_map(available_space, |known, available| {
                        known.and_then(|_| available.into_option())
                    });
                let text_layout = text_layout
                    .get_or_insert_with(|| inline_context.laid_out.clone().unwrap_or_default());
                let result = self.measure_inline_context(
                    id,
                    inputs,
                    known_dimensions,
                    available_space,
                    definite_content_size,
                    text_mode,
                    alignment,
                    &inline_context,
                    text_layout,
                    &mut content_widths,
                    is_floated,
                    block_context,
                    measured_sizes,
                );
                let size = result.size;
                measurement = Some(result);
                size
            },
        );
        let measurement_was_produced = measurement.is_some();

        if let Some(mut measurement) = measurement {
            let text_layout = text_layout
                .as_ref()
                .expect("an inline measurement must retain its Parley layout");
            let basis = inputs
                .constraint_space(writing_mode)
                .margin_padding_percentage_basis();
            let padding = style
                .padding()
                .resolve_or_zero(basis, resolve_stylo_calc_value);
            let border = style
                .border()
                .resolve_or_zero(basis, resolve_stylo_calc_value);
            let inset = padding + border;
            let content_size = (output.size - inset.sum_axes()).map(|size| size.max(0.0));
            let relative_height_is_definite = !writing_mode.is_horizontal() || definite_size.height;
            let containing_block_size = Size {
                width: Some(content_size.width),
                height: relative_height_is_definite.then_some(content_size.height),
            };
            let block_offset = single_subject_block_alignment_offset(
                Some(style.align_content()),
                content_size.get_abs(text_mode.block_axis()) - measurement.alignment_block_size,
            );
            measurement.translate_block_axis(block_offset);
            let block_start = match text_mode {
                taffy::WritingMode::VerticalRl => inset.right,
                taffy::WritingMode::VerticalLr => inset.left,
                _ => inset.top,
            };
            output.block_content_end =
                Some(measurement.alignment_block_size + block_start + block_offset);
            if text_mode.is_horizontal() {
                output.scrollable_overflow_rect.bottom =
                    output.scrollable_overflow_rect.bottom.max(
                        measurement.scrollable_block_size
                            + padding.vertical_axis_sum()
                            + block_offset.max(0.0),
                    );
                output.baselines.first = measurement.first_baseline.map(|y| y + inset.top);
                output.baselines.last = measurement.last_baseline.map(|y| y + inset.top);
            } else {
                output.scrollable_overflow_rect.right = output.scrollable_overflow_rect.right.max(
                    measurement.scrollable_block_size
                        + padding.horizontal_axis_sum()
                        + block_offset.max(0.0),
                );
                let physical_x = |block: f32| {
                    if text_mode.is_block_flow_reversed() {
                        inset.left + content_size.width - block
                    } else {
                        inset.left + block
                    }
                };
                output.horizontal_baselines.first = measurement.first_baseline.map(physical_x);
                output.horizontal_baselines.last = measurement.last_baseline.map(physical_x);
            }
            if measurement.has_non_phantom_line {
                output.margins_can_collapse_through = false;
            }
            output = output.with_block_constraint_dependency(
                self.quirks_mode == style::context::QuirksMode::Quirks
                    && !definite_size.height
                    && !inline_context.objects.is_empty(),
            );
            if final_layout_requested {
                // Intrinsic and flex/grid probes need only the numeric IFC
                // result. Materialize CSSOM/paint fragments once, after the
                // accepted layout has received its final block alignment.
                let line_placements = measurement
                    .line_placements
                    .as_mut()
                    .expect("final inline layout must retain line placements");
                if let Some(clamp) = inline_context.line_clamp.as_mut() {
                    clamp.show_marker = measurement.show_clamp_marker;
                }
                let coordinates = crate::inline::InlineCoordinates::for_lines(
                    text_mode,
                    content_size.width,
                    line_placements,
                );
                let fragments = build_inline_fragments(
                    &inline_context,
                    text_layout,
                    line_placements,
                    coordinates,
                );
                let content_offset = Point {
                    x: padding.left + border.left,
                    y: padding.top + border.top,
                };
                self.record_inline_containing_edges(
                    id,
                    &fragments,
                    line_placements,
                    content_offset,
                    containing_block_size.get_abs(text_mode.inline_axis()),
                );
                self.position_inline_objects(
                    &inline_context,
                    text_layout,
                    &measurement,
                    content_offset,
                    containing_block_size,
                    coordinates,
                );
                inline_context.fragments = fragments;
                inline_context.relative_height_is_definite = relative_height_is_definite;
                inline_context.line_placements = measurement
                    .line_placements
                    .take()
                    .expect("final inline layout lost its line placements");
            }
        }

        if final_layout_requested && measurement_was_produced {
            inline_context.laid_out = text_layout;
        } else if final_reuses_accepted_layout {
            // Preserve the previously accepted lines if a future Taffy leaf
            // fast path can satisfy PerformLayout without invoking measure.
            inline_context.laid_out = text_layout;
        } else {
            inline_context.measurement_layout = text_layout;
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
        definite_content_size: Size<Option<f32>>,
        text_mode: taffy::WritingMode,
        alignment: parley::Alignment,
        context: &InlineFormattingContext,
        layout: &mut parley::Layout<crate::stylo_to_parley::TextBrush>,
        content_widths_memo: &mut InlineContentWidthsMemo,
        is_floated: bool,
        block_context: Option<&mut BlockContext<'_>>,
        mut measured_sizes: Option<&mut MeasuredSizes>,
    ) -> InlineMeasurement {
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
            percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
            available_space,
            block_auto_behavior: AutoSizeBehavior::FitContent,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        if text_mode.is_horizontal() {
            child_inputs.parent_size.height = definite_content_size.height.or_else(|| {
                self.inherited_percentage_height_for_children(owner.to_taffy(), inputs)
            });
        } else {
            child_inputs.parent_size.width = definite_content_size.width;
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
        let percentage_basis = inline_percentage_basis(
            available_space.get_abs(text_mode.inline_axis()),
            inputs.sizing_purpose,
        );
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
                        margins,
                        baseline.is_some()
                            && object.vertical_align.kind == crate::LayoutInlineAlignment::Baseline,
                        measured_sizes.as_deref_mut(),
                    );
                    if let Some(sizes) = &mut measured_sizes {
                        sizes.insert(object.box_id, child_output.size);
                    }
                    let margin_size = text_mode.to_logical(margins.sum_axes() + child_output.size);
                    inline_box.width = margin_size.inline_size.max(0.0);
                    inline_box.height = margin_size.block_size.max(0.0);
                    let object_index = usize::try_from(inline_box.id)
                        .expect("Parley returned an inline object id outside usize");
                    let measurement = AtomicMeasurement {
                        output: child_output,
                        margins,
                    };
                    atomic_baseline_ascents[object_index] =
                        measurement.baseline_ascent(text_mode, baseline, inline_box.height);
                    atomic[object_index] = Some(measurement);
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
                    let (margin, padding, border) = match (text_mode.is_horizontal(), physical_left)
                    {
                        (true, true) => (margins.left, padding.left, border.left),
                        (true, false) => (margins.right, padding.right, border.right),
                        (false, true) => (margins.top, padding.top, border.top),
                        (false, false) => (margins.bottom, padding.bottom, border.bottom),
                    };
                    inline_box.width = (margin + padding + border).max(0.0);
                    inline_box.height = 0.0;
                    // An opening tag with no advance is a structural marker.
                    // Giving it its own soft break would strand it after a
                    // wrapping atom and create an empty fragment on that line.
                    if logical_start {
                        inline_box.kind = if inline_box.width == 0.0 {
                            parley::InlineBoxKind::OutOfFlow
                        } else {
                            parley::InlineBoxKind::InFlow
                        };
                    }
                    let object_index = usize::try_from(inline_box.id)
                        .expect("Parley returned an inline object id outside usize");
                    structural_edge_contributions[object_index] = InlineEdgeContribution {
                        creates_line: margin != 0.0 || padding != 0.0 || border != 0.0,
                        has_border_or_padding,
                    };
                }
            }
        }

        // Parley always consumes an inline advance and returns a stack of
        // lines. Keep Taffy's constraints physical up to this boundary.
        let axis = text_mode.inline_axis();
        let known = text_mode.to_logical(known_dimensions);
        let available_inline = available_space.get_abs(axis);
        let containing_width = known
            .inline_size
            .or_else(|| available_inline.into_option())
            .unwrap_or_default();
        let (indent, indent_options) = self.boxes[owner].style.text_indent(containing_width);
        layout.set_text_indent(indent, indent_options);
        // Inline-object dimensions can depend on the current Taffy probe. A
        // pure-text IFC has no such mutable input, so its shaped cluster scan
        // can be shared by all intrinsic and final probes in this fresh pass.
        let content_widths =
            content_widths_memo.content_widths_for_probe(layout, indent, indent_options);
        let has_definite_inline = known.inline_size.is_some()
            || inputs.known_dimensions.get_abs(axis).is_some()
            || self.boxes[owner]
                .style
                .numeric()
                .size()
                .get_abs(axis)
                .maybe_resolve(inputs.parent_size.get_abs(axis), resolve_stylo_calc_value)
                .is_some();
        let is_unstretched_flex_or_grid_item = inputs.run_mode == RunMode::PerformLayout
            && inputs.known_dimensions.get_abs(axis).is_none()
            && self.boxes[owner].layout_parent.is_some_and(|parent| {
                let display = self.boxes[parent].style.display();
                display.is_flex_container() || display.is_grid_container()
            });
        let is_intrinsic_contribution = matches!(
            inputs.sizing_purpose,
            SizingPurpose::IntrinsicContribution | SizingPurpose::ContentProbe
        );
        let shrink_to_fit = !has_definite_inline
            && (text_mode.is_orthogonal_to(inputs.parent_writing_mode) && !text_mode.is_horizontal()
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
        if !matches!(available_inline, AvailableSpace::Definite(_)) || shrink_to_fit {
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
        let mut width = known
            .inline_size
            .unwrap_or_else(|| match available_inline {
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
        if shrink_to_fit && inputs.sizing_mode == SizingMode::InherentSize {
            // Intrinsic probes may have unbounded space even when min/max
            // sizes constrain the paragraph. Break against the used size.
            let resolve = |length: taffy::LengthPercentageAuto| {
                length.maybe_resolve(inputs.parent_size.get_abs(axis), resolve_stylo_calc_value)
            };
            let minimum = resolve(owner_style.min_size().get_abs(axis));
            let maximum = (!text_mode.is_horizontal())
                .then(|| resolve(owner_style.max_size().get_abs(axis)))
                .flatten();
            if minimum.is_some() || maximum.is_some() {
                let inset = if owner_style.box_sizing() == BoxSizing::BorderBox {
                    let basis = inputs
                        .constraint_space(parent_writing_mode)
                        .margin_padding_percentage_basis();
                    let padding = owner_style
                        .padding()
                        .resolve_or_zero(basis, resolve_stylo_calc_value);
                    let border = owner_style
                        .border()
                        .resolve_or_zero(basis, resolve_stylo_calc_value);
                    (padding + border).sum_axes().get_abs(axis)
                } else {
                    0.0
                };
                if let Some(maximum) = maximum {
                    width = width.min((maximum - inset).max(0.0));
                }
                if let Some(minimum) = minimum {
                    width = width.max((minimum - inset).max(0.0));
                }
            }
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
        let max_advance = match available_inline {
            AvailableSpace::MaxContent if text_mode.is_horizontal() => None,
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
            || (text_mode.is_horizontal()
                && block_context
                    .as_ref()
                    .is_some_and(|context| context.has_floats()))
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
                    measured_sizes.as_deref_mut(),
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
                    measured_sizes,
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
        InlineMeasurement {
            size: text_mode.to_physical(taffy::geometry::LogicalSize {
                inline_size: width,
                block_size: known.block_size.unwrap_or(height),
            }),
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
        mut measured_sizes: Option<&mut MeasuredSizes>,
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
                        world.compute_child_layout_with_measurements(
                            child.to_taffy(),
                            layout_inputs,
                            measured_sizes.as_deref_mut(),
                        )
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
                    if let Some(sizes) = &mut measured_sizes {
                        sizes.insert(child, output.size);
                    }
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
        containing_block_size: Size<Option<f32>>,
        coordinates: crate::inline::InlineCoordinates,
    ) {
        let flow_start_x =
            if self.boxes[context.root_style].style.direction() == InlineDirection::Rtl {
                containing_block_size.width.unwrap_or_default()
            } else {
                0.0
            };
        // Even an empty or clamped paragraph has a static flow start. A
        // positioned line fragment below supplies the more specific anchor.
        if self
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.inline_oof_producers.contains(&context.root_style))
        {
            for object in context.objects.iter().filter(|object| {
                object.role == InlineObjectRole::OutOfFlow
                    && self.boxes[object.box_id].style.has_auto_inset_axis()
            }) {
                self.inline_static_positions.insert(
                    object.box_id,
                    InlineStaticPosition {
                        owner: context.root_style,
                        point: Point {
                            x: content_offset.x + flow_start_x,
                            y: content_offset.y,
                        },
                    },
                );
            }
        }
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
                    if !style.has_auto_inset_axis() {
                        continue;
                    }
                    let inline_level = style.hypothetical_display_is_inline_level();
                    let block_offset = if style.numeric().inset().top.is_auto()
                        && style.numeric().inset().bottom.is_auto()
                        && let Some(placement) = line_placement
                    {
                        let has_preceding_content = !inline_level
                            && placement.first_in_flow_item_index.is_some_and(|index| {
                                if rtl {
                                    index > item_index
                                } else {
                                    index < item_index
                                }
                            });
                        // Inline placeholders use the line's block-start.
                        // Hypothetical blocks follow any preceding line content.
                        placement.rect.y
                            + if has_preceding_content {
                                placement.rect.height
                            } else {
                                0.0
                            }
                    } else {
                        positioned.y + vertical_offset
                    };
                    self.inline_static_positions.insert(
                        object.box_id,
                        InlineStaticPosition {
                            owner: context.root_style,
                            point: Point {
                                x: content_offset.x
                                    + if inline_level {
                                        positioned.x
                                    } else {
                                        flow_start_x
                                    },
                                y: content_offset.y + block_offset,
                            },
                        },
                    );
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
                    &self.boxes[context.root_style].style,
                );
                // Project the margin box first. Physical margins and relative
                // insets move the child without rotating its contents.
                let rect = coordinates.rect(crate::LayoutRect::new(
                    positioned.x,
                    positioned.y + vertical_offset,
                    positioned.width,
                    positioned.height,
                ));
                self.set_inline_child_layout(
                    object.box_id,
                    Point {
                        x: content_offset.x + rect.x + atomic.margins.left + inset_offset.x,
                        y: content_offset.y + rect.y + atomic.margins.top + inset_offset.y,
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
        percentage_basis: Option<f32>,
    ) {
        let style = self.boxes[child].style.numeric();
        let padding = style
            .padding()
            .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
        let border = style
            .border()
            .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
        let margin = style
            .margin()
            .resolve_or_zero(percentage_basis, resolve_stylo_calc_value);
        self.boxes[child].unrounded_layout = Layout {
            order: u32::try_from(order).unwrap_or(u32::MAX),
            location,
            size: output.size,
            scrollable_overflow_rect: output.scrollable_overflow_rect,
            scrollbar_size: Size::ZERO,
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

impl AtomicMeasurement {
    /// Measure from line-over: the top margin edge in horizontal text and
    /// the right margin edge in both vertical modes.
    fn baseline_ascent(
        &self,
        mode: taffy::WritingMode,
        kind: Option<AtomicInlineBaseline>,
        block_size: f32,
    ) -> Option<f32> {
        let baselines = if mode.is_horizontal() {
            self.output.baselines
        } else {
            self.output.horizontal_baselines
        };
        let offset = match kind {
            Some(AtomicInlineBaseline::First) => baselines.first,
            Some(AtomicInlineBaseline::Last) => baselines.last,
            None => None,
        };
        if mode.is_horizontal() {
            offset.map(|y| self.margins.top + y)
        } else {
            // A replaced or baselineless box sits on the central baseline.
            Some(offset.map_or(block_size * 0.5, |x| {
                self.margins.right + self.output.size.width - x
            }))
        }
    }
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
        text_mode: taffy::WritingMode::HorizontalTb,
        measurement_layout: Some(parley::Layout::default()),
        laid_out: None,
        relative_height_is_definite: false,
        line_clamp: None,
        content_widths: InlineContentWidthsMemo::default(),
        text_spans: Vec::new(),
        source_map: Vec::new(),
        selection: None,
        objects: Vec::new(),
        style_struts: Vec::new(),
        parent_strut: None,
        uses_quirks_line_height: false,
        suppress_box_wraps: false,
        root_includes_used_font_metrics: false,
        style_parents: Vec::new(),
        repaint_brushes: None,
        structural_boxes: Default::default(),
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
        let mut style = self.get_core_container_style(node);
        // An authored table height is a minimum for the rows. Let the OOF
        // solver request their used height before resolving the position.
        if style.is_table() && !self.is_viewport_taffy_node(node) {
            let item = &self.boxes[LayoutBoxId::from_taffy(node)];
            if item.kind.is_table_wrapper() && item.style.uses_horizontal_writing_mode() {
                style.measure_table_height();
            }
        }
        style
    }
    fn get_detailed_layout_info(&self, node: NodeId) -> &taffy::DetailedLayoutInfo<Atom> {
        if self.is_viewport_taffy_node(node) {
            return &taffy::DetailedLayoutInfo::None;
        }
        self.native_grid_details
            .get(&LayoutBoxId::from_taffy(node))
            .unwrap_or(&taffy::DetailedLayoutInfo::None)
    }
    fn resolve_oof_input(
        &self,
        owner: NodeId,
        candidate: taffy::OofCandidate,
        containing_block: taffy::OofContainingBlock,
        pending: &[taffy::OofCandidate],
    ) -> Result<taffy::OofLayoutInput, NodeId> {
        self.resolve_positioned_input(owner, candidate, containing_block, pending)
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
    mod block_subtree;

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
    fn css_subpixel_rounding_preserves_cumulative_edges() {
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
            percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
            parent_writing_mode: WritingMode::HorizontalTb,
            available_space: Size {
                width: AvailableSpace::Definite(60.0),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let first = world.compute_inline_formatting_context(owner, inputs, None, None);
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
        world.compute_inline_formatting_context(owner, probe, None, None);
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

        let warm = world.compute_inline_formatting_context(owner, inputs, None, None);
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
        let updated = world.compute_inline_formatting_context(owner, changed, None, None);
        let mut cold = text_world();
        let cold_output = cold.compute_inline_formatting_context(owner, changed, None, None);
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
        let overridden = world.compute_inline_formatting_context(owner, changed, None, None);
        assert_ne!(overridden, updated);
        assert_eq!(world.inline_numeric_reuse.as_ref().unwrap().hits(), 0);

        let mut cold_override = text_world();
        cold_override.inline_numeric_reuse = None;
        cold_override.boxes[0].style = world.boxes[0].style.clone();
        let cold_overridden =
            cold_override.compute_inline_formatting_context(owner, changed, None, None);
        assert_eq!(overridden, cold_overridden);
        assert_eq!(output_signature(&world), output_signature(&cold_override));

        // Change the parent's raw width budget.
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
        let fixed_output = fixed.compute_inline_formatting_context(owner, raw_narrow, None, None);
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
        let reused = fixed.compute_inline_formatting_context(owner, raw_wide, None, None);
        assert_eq!(fixed.inline_numeric_reuse.as_ref().unwrap().hits(), 1);
        assert_eq!(reused, fixed_output);
        assert_eq!(output_signature(&fixed), fixed_signature);

        let mut cold_fixed = text_world();
        cold_fixed.inline_numeric_reuse = None;
        let cold_recomputed =
            cold_fixed.compute_inline_formatting_context(owner, raw_wide, None, None);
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
            percentage_resolution_context: taffy::PercentageResolutionContext::Ordinary,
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
