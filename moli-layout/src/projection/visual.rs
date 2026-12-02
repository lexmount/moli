use std::{collections::HashMap, fmt::Debug, hash::Hash};

use super::{OutputProjection, PaintMetadata, ScrollProjection, paint_order::assign_paint_order};
use crate::{
    FrozenLayoutTree, LayoutBoxId, LayoutScrollExtent, LayoutSize, LayoutWorld,
    ResolvedLayoutStyle, layout_tree::LayoutScrollbarControls, stacking::is_flex_or_grid_item,
};

pub(super) fn styles_preserve_spatial_spaces<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
    tree: &FrozenLayoutTree<N>,
    scroll: Option<&ScrollProjection<N>>,
) -> bool {
    let (Some(before), Some(after)) = (tree.scroll_projection.as_deref(), scroll) else {
        return false;
    };
    previous.keys().all(|&id| {
        let index = world.boxes.index_of(id);
        let before = before.resolved_transform(index);
        let after = after.resolved_transform(index);
        before.establishes_property_space == after.establishes_property_space
            && before.has_unsupported_3d == after.has_unsupported_3d
    })
}

pub(super) fn styles_preserve_stacking_contexts<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
) -> bool {
    previous.iter().all(|(&id, old_style)| {
        let layout_box = &world.boxes[id];
        let is_root = id == world.root;
        let is_item = is_flex_or_grid_item(world, id);
        old_style.creates_stacking_context(
            is_root,
            is_item,
            layout_box.is_eligible_for_paint_or_layout_containment(),
        ) == layout_box.creates_stacking_context(is_root, is_item)
    })
}

/// Reorder the existing fragments when their local geometry and clips are valid.
pub(super) fn refresh_paint_order<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    tree: &mut FrozenLayoutTree<N>,
    paint_metadata: &mut PaintMetadata,
) {
    for fragment in &mut tree.fragments {
        fragment.paint_order = None;
        fragment.clip_chain = None;
    }
    for controls in &mut tree.scrollbar_controls {
        controls.paint_order = None;
    }
    let boxes = &tree.boxes;
    assign_paint_order(
        world,
        paint_metadata,
        &mut tree.fragments,
        &mut tree.scrollbar_controls,
        |index| boxes[index].clip_chain,
        |index| boxes[index].scroll_extent.scrollbar_controls_index(),
    );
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
                    && new.scrollbar_corner.is_some() == old.scrollbar_corner.is_some()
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
                scrollbar_controls[after].paint_order = tree.scrollbar_controls[before].paint_order;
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
