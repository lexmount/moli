use std::{collections::HashMap, fmt::Debug, hash::Hash};

use style::properties::ComputedValues;

use super::{OutputProjection, ScrollProjection};
use crate::{
    FrozenLayoutTree, LayoutBoxId, LayoutScrollExtent, LayoutSize, LayoutWorld,
    ResolvedLayoutStyle, layout_tree::LayoutScrollbarControls, stacking::is_flex_or_grid_item,
};

pub(super) fn styles_preserve_fragments<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous_styles: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
    tree: &FrozenLayoutTree<N>,
    scroll: Option<&ScrollProjection<N>>,
    preserves_fragment_style: impl Fn(&ComputedValues, &ComputedValues) -> bool,
) -> bool {
    let (Some(before), Some(after)) = (tree.scroll_projection.as_deref(), scroll) else {
        return false;
    };
    previous_styles.iter().all(|(&id, old_style)| {
        let layout_box = &world.boxes[id];
        let (Some(old), Some(new)) = (
            old_style.stylo_computed_values(),
            layout_box.style.stylo_computed_values(),
        ) else {
            return false;
        };
        let index = world.boxes.index_of(id);
        let old_transform = before.resolved_transform(index);
        let new_transform = after.resolved_transform(index);
        let is_root = id == world.root;
        let is_item = is_flex_or_grid_item(world, id);
        old_transform.establishes_property_space == new_transform.establishes_property_space
            && old_transform.has_unsupported_3d == new_transform.has_unsupported_3d
            && old_style.creates_stacking_context(
                is_root,
                is_item,
                layout_box.is_eligible_for_paint_or_layout_containment(),
            ) == layout_box.creates_stacking_context(is_root, is_item)
            && preserves_fragment_style(old, new)
    })
}

fn scrollbar_controls<'a>(
    extent: &LayoutScrollExtent,
    controls: &'a [LayoutScrollbarControls],
) -> Option<&'a LayoutScrollbarControls> {
    controls.get(extent.scrollbar_controls_index()?)
}

fn preserves_scroll_metadata(
    old: &LayoutScrollExtent,
    new: &LayoutScrollExtent,
    old_controls: Option<&LayoutScrollbarControls>,
    new_controls: Option<&LayoutScrollbarControls>,
) -> bool {
    new.scrollport == old.scrollport
        && new.is_scroll_container == old.is_scroll_container
        && match (old_controls, new_controls) {
            (None, None) => true,
            (Some(old), Some(new)) => {
                new.horizontal_scrollbar.is_some() == old.horizontal_scrollbar.is_some()
                    && new.vertical_scrollbar.is_some() == old.vertical_scrollbar.is_some()
            }
            _ => false,
        }
}

impl<N: Copy + Debug + Eq + Hash> OutputProjection<'_, N> {
    pub(super) fn preserves_fragment_metadata(&self, tree: &FrozenLayoutTree<N>) -> bool {
        self.scroll_extents
            .iter()
            .zip(&tree.boxes)
            .all(|(next, layout_box)| {
                let current = &layout_box.scroll_extent;
                preserves_scroll_metadata(
                    current,
                    next,
                    scrollbar_controls(current, &tree.scrollbar_controls),
                    scrollbar_controls(next, &self.scrollbar_controls),
                )
            })
    }

    pub(super) fn update_frozen_coordinates(
        self,
        tree: &mut FrozenLayoutTree<N>,
        content_size: LayoutSize,
        scroll_projection: Option<Box<ScrollProjection<N>>>,
    ) {
        // Fragments and clips are expressed in these spaces' local coordinates.
        let mut scrollbar_controls = self.scrollbar_controls;
        for (((layout_box, geometry), scroll_extent), space) in tree
            .boxes
            .iter_mut()
            .zip(self.boxes)
            .zip(self.scroll_extents)
            .zip(self.coordinate_spaces)
        {
            layout_box.geometry.layout_origin_in_document = geometry.layout_origin_in_document;
            if let (Some(before), Some(after)) = (
                layout_box.scroll_extent.scrollbar_controls_index(),
                scroll_extent.scrollbar_controls_index(),
            ) {
                let previous = &tree.scrollbar_controls[before];
                scrollbar_controls[after].paint_order = previous.paint_order;
                scrollbar_controls[after].clip_chain = previous.clip_chain;
            }
            layout_box.scroll_extent = scroll_extent;
            layout_box.coordinate_space = space.in_viewport(geometry.id, self.viewport_scroll);
        }
        tree.scrollbar_controls = scrollbar_controls;
        tree.viewport_scroll = self.viewport_scroll;
        tree.content_size = content_size;
        tree.scroll_projection = scroll_projection;
    }
}
