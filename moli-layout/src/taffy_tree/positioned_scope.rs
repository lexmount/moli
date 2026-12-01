use std::collections::{HashMap, HashSet};
use std::{fmt::Debug, hash::Hash, time::Instant};

use taffy::{
    AlignItemsKeyword, Layout, LayoutInput, LayoutOutput, LayoutPartialTree, OofItemStyle, Point,
};

use crate::{
    LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutElementCategory, LayoutNamespace,
    LayoutReplacedKind, LayoutViewport, LayoutWorld, overflow::OverflowProjection,
};

use super::{
    NumericTree, PositionedStaticSource, finish_inline_positioned_layout, prepare_layout_tree,
    round_layout_to_css_subpixels, validate_numeric_depth,
};

#[derive(Clone, Debug)]
pub(crate) struct PositionedLayout {
    inputs: LayoutInput,
    output: LayoutOutput,
}

#[derive(Debug, Default)]
pub(crate) struct PositionedLayouts {
    measurements: HashMap<LayoutBoxId, PositionedLayout>,
}

impl PositionedLayouts {
    pub(crate) fn is_empty(&self) -> bool {
        self.measurements.is_empty()
    }

    pub(crate) fn contains(&self, id: LayoutBoxId) -> bool {
        self.measurements.contains_key(&id)
    }

    pub(crate) fn retain(&mut self, live: impl Fn(LayoutBoxId) -> bool) {
        self.measurements.retain(|&id, _| live(id));
    }
}

type PlaceholderLayouts = HashMap<(LayoutBoxId, LayoutBoxId), (Layout, Layout)>;

/// A positioned box whose existing containing block supplies both dimensions.
/// Its outer placement is retained while its formatting children are updated.
#[derive(Debug)]
pub(crate) struct PositionedScope {
    pub(crate) root: LayoutBoxId,
    layout: PositionedLayout,
    placeholders: PlaceholderLayouts,
}

pub(crate) fn reusable_positioned_box<N>(layout_box: &LayoutBox<N>) -> bool {
    layout_box.style.is_absolute_positioned()
        && !layout_box.style.has_auto_inset_axis()
        && layout_box.style.uses_horizontal_writing_mode()
        && !layout_box.style.has_deferred_intrinsic_sizing()
        && has_independent_size(&layout_box.style.numeric())
        && matches!(
            layout_box.kind,
            LayoutBoxKind::PrincipalBlock
                | LayoutBoxKind::PrincipalFlowRoot
                | LayoutBoxKind::PrincipalFlex
        )
        && layout_box.element_semantics().is_some_and(|element| {
            element.namespace == LayoutNamespace::Html
                && element.replaced.is_none()
                && element.category == LayoutElementCategory::Generic
        })
}

fn has_independent_size(style: &impl OofItemStyle) -> bool {
    // Final layout inputs contain a width even when the parent's absolute
    // layout resolved it through a fit-content probe. Admit only sizes the
    // containing block could resolve before measuring this box's children.
    let size = style.size();
    let min_size = style.min_size();
    let max_size = style.max_size();
    if [
        size.width,
        size.height,
        min_size.width.into(),
        min_size.height.into(),
        max_size.width.into(),
        max_size.height.into(),
    ]
    .into_iter()
    .any(taffy::Dimension::is_sizing_keyword)
    {
        return false;
    }

    let stretch = [style.align_self(), style.justify_self()]
        .into_iter()
        .flatten()
        .all(|align| {
            matches!(
                align.keyword,
                AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch
            )
        });

    let inset = style.inset();
    (!size.width.is_auto() || (stretch && !inset.left.is_auto() && !inset.right.is_auto()))
        && (!size.height.is_auto() || (stretch && !inset.top.is_auto() && !inset.bottom.is_auto()))
}

pub(crate) fn supported_scope_member<N>(layout_box: &LayoutBox<N>) -> bool {
    layout_box.style.uses_horizontal_writing_mode()
        && !layout_box.style.is_floated()
        && !layout_box.style.display().is_grid_container()
        && !layout_box.style.display().is_list_item()
        && !layout_box.style.is_fixed_positioned()
        && !(layout_box.style.is_out_of_flow() && layout_box.style.has_auto_inset_axis())
        && !layout_box.kind.is_internal_table_box()
        && !crate::table::is_table_root(layout_box.kind)
        && layout_box.kind != LayoutBoxKind::TableCaption
        && !layout_box
            .style
            .stylo_computed_values()
            .is_some_and(|values| values.clone_container_type().is_size_container_type())
        && layout_box.element_semantics().is_none_or(|element| {
            !matches!(
                element.category,
                LayoutElementCategory::FormControl(_) | LayoutElementCategory::List(_)
            ) && element
                .replaced
                .is_none_or(|kind| kind == LayoutReplacedKind::Svg)
        })
}

pub(crate) fn scope_members<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
) -> HashSet<LayoutBoxId> {
    let mut members = HashSet::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if members.insert(id) {
            pending.extend(world.boxes[id].children.iter().copied());
        }
    }
    members
}

fn has_closed_numeric_children<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
) -> bool {
    members.iter().all(|&id| {
        let item = &world.boxes[id];
        supported_scope_member(item)
            && (id == root
                || (item
                    .layout_parent
                    .is_some_and(|parent| members.contains(&parent))
                    && item
                        .inline_context_owner
                        .is_none_or(|owner| members.contains(&owner))
                    && (!item.style.is_out_of_flow()
                        || item
                            .positioned_containing_block
                            .is_some_and(|container| members.contains(&container)))))
            && item
                .layout_children
                .iter()
                .all(|child| members.contains(child))
    })
}

impl PositionedScope {
    pub(crate) fn prepare<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
        members: &HashSet<LayoutBoxId>,
    ) -> Option<Self> {
        let tree = world.numeric_tree.as_ref()?;
        if !tree.covers(world.boxes.len())
            || tree.overflow.is_none()
            || tree.separate_fixed_viewport
            || !tree.table_roots.is_empty()
            || world.boxes.values().any(|item| {
                item.element_semantics()
                    .is_some_and(|element| element.replaced == Some(LayoutReplacedKind::Frame))
            })
            || !has_closed_numeric_children(world, root, members)
        {
            return None;
        }
        let layout = world
            .positioned_layouts
            .as_ref()?
            .measurements
            .get(&root)?
            .clone();
        let mut placeholders = HashMap::new();
        for source in &tree.positioned_static_sources {
            match *source {
                PositionedStaticSource::BlockPlaceholder {
                    child,
                    placeholder,
                    container,
                } if !members.contains(&child) && !members.contains(&container) => {
                    let item = &world.boxes[placeholder];
                    placeholders.insert(
                        (child, container),
                        (item.unrounded_layout, item.final_layout),
                    );
                }
                PositionedStaticSource::FlexContainer { child, container }
                    if !members.contains(&child) && !members.contains(&container) => {}
                _ => return None,
            }
        }
        Some(Self {
            root,
            layout,
            placeholders,
        })
    }

    pub(crate) fn measure<N: Copy + Debug + Eq + Hash>(
        self,
        world: &mut LayoutWorld<N>,
        members: &HashSet<LayoutBoxId>,
        viewport: LayoutViewport,
    ) -> Result<Option<(OverflowProjection, bool)>, crate::LayoutError> {
        let rebuilt = !world
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.covers(world.boxes.len()));
        if rebuilt {
            for item in world.boxes.values_mut() {
                item.layout_parent = None;
                item.layout_children.clear();
                item.positioned_containing_block = None;
            }
            world.viewport_layout.children.clear();
            let (positioned_static_sources, table_roots) = prepare_layout_tree(world, false);
            validate_numeric_depth(world)?;
            let mut compatible = table_roots.is_empty();
            let mut placeholders = self.placeholders;
            for source in &positioned_static_sources {
                if let PositionedStaticSource::BlockPlaceholder {
                    child,
                    placeholder,
                    container,
                } = *source
                {
                    if let Some((unrounded, final_layout)) =
                        placeholders.remove(&(child, container))
                    {
                        world.boxes[placeholder].unrounded_layout = unrounded;
                        world.boxes[placeholder].final_layout = final_layout;
                    } else {
                        compatible = false;
                    }
                }
            }
            world.numeric_tree = Some(NumericTree {
                box_count: world.boxes.len(),
                separate_fixed_viewport: false,
                positioned_static_sources,
                table_roots,
                overflow: None,
                overflow_dirty: HashSet::new(),
            });
            if !compatible || !placeholders.is_empty() {
                return Ok(None);
            }
        }
        if !has_closed_numeric_children(world, self.root, members) {
            return Ok(None);
        }
        world.begin_numeric_layout_tracking();
        for &id in members {
            world.boxes[id].style.prepare_scrollbar_layout(false, true);
            if id != self.root {
                world.boxes[id].inline_static_position = None;
            }
            world.clear_layout_caches(id);
        }
        let started = moli_trace::cpu_profile_enabled().then(Instant::now);
        let output = world.compute_child_layout(self.root.to_taffy(), self.layout.inputs);
        if !same_outer_layout(&self.layout.output, &output) {
            world.finish_numeric_layout_tracking();
            return Ok(None);
        }
        // The root keeps its accepted placement. Its descendants may acquire
        // inline positions during remeasurement, including nested adapters.
        finish_inline_positioned_layout(world, viewport, Some(self.root));
        let mut touched = world.finish_numeric_layout_tracking();
        let solve_us = started.map(|started| started.elapsed().as_micros());
        world.boxes[self.root]
            .unrounded_layout
            .scrollable_overflow_rect = output.scrollable_overflow_rect;
        round_positioned_subtree(world, self.root);
        let tree = world
            .numeric_tree
            .as_mut()
            .expect("scope has numeric relationships");
        touched.extend(tree.overflow_dirty.drain());
        touched.extend(members.iter().copied());
        let overflow = tree.overflow.take().map_or_else(
            || OverflowProjection::new(world, viewport),
            |mut previous| {
                previous.refresh(world, viewport, &touched);
                *previous
            },
        );
        if let Some(solve_us) = solve_us {
            let inline_positioned = members
                .iter()
                .filter(|&&id| id != self.root && world.boxes[id].inline_static_position.is_some())
                .count();
            tracing::info!(target: "moli_cpu_profile", stage = "layout_positioned_subtree",
                solve_us, rebuilt_graph = rebuilt, inline_positioned,
                descendant_count = members.len().saturating_sub(1));
        }
        Ok(Some((overflow, rebuilt)))
    }
}

fn round_positioned_subtree<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    root: LayoutBoxId,
) {
    let mut ancestors = Vec::new();
    let mut parent = world.boxes[root].layout_parent;
    while let Some(id) = parent {
        let item = &world.boxes[id];
        ancestors.push(item.unrounded_layout.location);
        parent = item.layout_parent;
    }
    let viewport = &mut world.viewport_layout;
    let origin =
        ancestors
            .into_iter()
            .rev()
            .fold(viewport.unrounded_layout.location, |origin, location| {
                Point {
                    x: origin.x + location.x,
                    y: origin.y + location.y,
                }
            });
    // Taffy rounds cumulative edges in ancestor order. Use the viewport as
    // a pass-local rounding parent at the scope's unchanged parent origin.
    let location = std::mem::replace(&mut viewport.unrounded_layout.location, origin);
    let children = std::mem::replace(&mut viewport.children, vec![root]);
    round_layout_to_css_subpixels(world, world.viewport_taffy_node());
    world.viewport_layout.unrounded_layout.location = location;
    world.viewport_layout.children = children;
}

fn same_outer_layout(previous: &LayoutOutput, current: &LayoutOutput) -> bool {
    fn inside_border_box(output: &LayoutOutput) -> bool {
        let rect = output.scrollable_overflow_rect;
        0.0 <= rect.left
            && rect.left <= rect.right
            && rect.right <= output.size.width
            && 0.0 <= rect.top
            && rect.top <= rect.bottom
            && rect.bottom <= output.size.height
    }

    if previous == current {
        return true;
    }
    if !inside_border_box(previous) || !inside_border_box(current) {
        return false;
    }
    let mut current = current.clone();
    current.scrollable_overflow_rect = previous.scrollable_overflow_rect;
    *previous == current
}

#[inline(never)]
pub(super) fn observe_positioned_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    inputs: LayoutInput,
    output: &LayoutOutput,
) {
    let Some(layouts) = &mut world.positioned_layouts else {
        return;
    };
    if !reusable_positioned_box(&world.boxes[id]) {
        return;
    }
    if inputs.known_dimensions_are_definite.width
        && inputs.known_dimensions_are_definite.height
        && inputs.known_dimensions.width.is_some_and(f32::is_finite)
        && inputs.known_dimensions.height.is_some_and(f32::is_finite)
        && output.oof_candidates.is_empty()
    {
        layouts.measurements.insert(
            id,
            PositionedLayout {
                inputs,
                output: output.clone(),
            },
        );
    } else {
        layouts.measurements.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::{has_independent_size, round_layout_to_css_subpixels, round_positioned_subtree};
    use crate::{LayoutBoxKind, LayoutDisplay, LayoutWorld, PaintColor, ResolvedLayoutStyle};
    use taffy::{AlignSelf, Dimension, Layout, LengthPercentageAuto, Rect, Size, Style};

    #[test]
    fn positioned_sizes_require_fixed_or_stretched_axes() {
        let inset = LengthPercentageAuto::length(0.0);
        let stretch = Style::<style::Atom> {
            inset: Rect {
                left: inset,
                right: inset,
                top: inset,
                bottom: inset,
            },
            ..Style::default()
        };
        assert!(has_independent_size(&stretch));

        let mut style = stretch.clone();
        style.justify_self = Some(AlignSelf::CENTER);
        assert!(!has_independent_size(&style));

        style = stretch.clone();
        style.inset.right = LengthPercentageAuto::auto();
        assert!(!has_independent_size(&style));

        style.size = Size {
            width: Dimension::length(480.0),
            height: Dimension::length(80.0),
        };
        assert!(has_independent_size(&style));

        style.size.width = Dimension::max_content();
        assert!(!has_independent_size(&style));
    }

    #[test]
    fn scoped_rounding_keeps_the_ancestors_fractional_origin() {
        let make_box = |id: u8, x, y| {
            let mut item = LayoutWorld::new_box(
                Some(id),
                None,
                None,
                id.to_string(),
                None,
                None,
                None,
                LayoutBoxKind::PrincipalBlock,
                ResolvedLayoutStyle::synthetic(
                    LayoutDisplay::Block,
                    Style::default(),
                    PaintColor::TRANSPARENT,
                ),
                None,
            );
            item.unrounded_layout.location.x = x;
            item.unrounded_layout.location.y = y;
            item.unrounded_layout.size = Size {
                width: 20.007,
                height: 21.005,
            };
            item
        };
        let mut world = LayoutWorld::new(make_box(0, 0.009, -0.011), false);
        let root = world.root;
        let wrapper = world.allocate(make_box(1, 5.013, 3.004));
        let scope = world.allocate(make_box(2, -0.007, 0.013));
        let child = world.allocate(make_box(3, 1.007, 2.009));
        world.viewport_layout.children.push(root);
        world.viewport_layout.unrounded_layout.location.x = 0.001;
        for (parent, child) in [(root, wrapper), (wrapper, scope), (scope, child)] {
            world.boxes[child].layout_parent = Some(parent);
            world.boxes[parent].layout_children.push(child);
        }
        let viewport = world.viewport_taffy_node();
        round_layout_to_css_subpixels(&mut world, viewport);
        let expected_scope = world.boxes[scope].final_layout;
        let expected_child = world.boxes[child].final_layout;
        world.boxes[wrapper].final_layout.location.x = 3.0;
        world.boxes[scope].final_layout = Layout::with_order(0);
        world.boxes[child].final_layout = Layout::with_order(0);

        round_positioned_subtree(&mut world, scope);

        assert_eq!(world.boxes[wrapper].final_layout.location.x, 3.0);
        assert_eq!(world.boxes[scope].final_layout, expected_scope);
        assert_eq!(world.boxes[child].final_layout, expected_child);
        assert_eq!(world.viewport_layout.children, [root]);
        assert_eq!(world.viewport_layout.unrounded_layout.location.x, 0.001);
    }
}
