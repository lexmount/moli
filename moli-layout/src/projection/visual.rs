use std::{collections::HashMap, fmt::Debug, hash::Hash};

use super::{
    OutputProjection, ScrollProjection,
    scroll::{apply_scroll_offset, clamp_scroll_offset},
    scroll_geometry::{ScrollGeometry, content_size},
};
use crate::{
    FrozenLayoutTree, LayoutBox, LayoutBoxId, LayoutOutputBoxId, LayoutPoint, LayoutScrollExtent,
    LayoutSize, LayoutViewport, LayoutWorld, ResolvedLayoutStyle,
    layout_tree::LayoutScrollbarControls, overflow::OverflowProjection,
    stacking::is_flex_or_grid_item, style::ResolvedLayoutTransform,
};

pub(super) fn styles_preserve_fragments<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous_styles: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
    before: &ScrollProjection<N>,
    after: impl Fn(LayoutBoxId) -> ResolvedLayoutTransform,
) -> bool {
    previous_styles.iter().all(|(&id, old_style)| {
        let layout_box = &world.boxes[id];
        let old_transform = before.resolved_transform(world.boxes.index_of(id));
        let new_transform = after(id);
        let is_root = id == world.root;
        let is_item = is_flex_or_grid_item(world, id);
        // 2D transform boundaries use the current placement. Changes in 3D
        // support can also change culling and diagnostics.
        old_transform.has_unsupported_3d == new_transform.has_unsupported_3d
            && (!old_transform.has_unsupported_3d
                || old_transform.establishes_property_space
                    == new_transform.establishes_property_space)
            && old_style.creates_stacking_context(
                is_root,
                is_item,
                layout_box.is_eligible_for_paint_or_layout_containment(),
            ) == layout_box.creates_stacking_context(is_root, is_item)
    })
}

/// Reuse measured local geometry whenever a change stays within the existing
/// spatial tree. Validate all changes before writing either boxes or placement.
pub(super) fn update_spatial_branches<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    viewport: LayoutViewport,
    previous: &HashMap<LayoutBoxId, ResolvedLayoutStyle>,
    tree: &mut FrozenLayoutTree<N>,
    overflow: &OverflowProjection,
    affected: &[LayoutOutputBoxId],
    requested: impl Fn(&LayoutBox<N>) -> LayoutPoint,
) -> bool {
    let Some(scroll) = tree.scroll_projection.as_deref_mut() else {
        return false;
    };
    if !scroll.can_update_visual_branches()
        || !styles_preserve_fragments(world, previous, scroll, |id| {
            overflow
                .geometry_and_overflow(world.boxes.index_of(id))
                .0
                .resolved_transform
        })
    {
        return false;
    }

    let root = world.output_id(world.root);
    let clamp = |id: LayoutOutputBoxId, extent: &LayoutScrollExtent| {
        clamp_scroll_offset(
            requested(&world.boxes[id.index()]),
            extent.minimum_offset,
            extent.maximum_offset,
        )
    };
    for &(id, _) in scroll.scroll_sources() {
        let extent = &tree.boxes[id.index()].scroll_extent;
        if id != root && clamp(id, extent) != extent.applied_offset {
            return false;
        }
    }

    let geometry = ScrollGeometry::new(world, viewport);
    let mut extents = Vec::with_capacity(affected.len());
    let mut transforms = Vec::with_capacity(previous.len());
    for &output_id in affected {
        let index = output_id.index();
        let (mut new, mut controls) =
            geometry.extent(index, overflow, requested(&world.boxes[index]));
        let old = &tree.boxes[index].scroll_extent;
        let old_controls = scrollbar_controls(old, &tree.scrollbar_controls);
        if !preserves_scroll_metadata(old, &new, old_controls, controls.as_ref())
            || (output_id != root && new.applied_offset != old.applied_offset)
        {
            return false;
        }
        let transform = overflow.geometry_and_overflow(index).0.resolved_transform;
        if transform != scroll.resolved_transform(index) {
            transforms.push((output_id, transform));
        }
        new.scrollbar_controls = old.scrollbar_controls;
        if let (Some(before), Some(after)) = (old_controls, controls.as_mut()) {
            after.paint_order = before.paint_order;
            after.clip_chain = before.clip_chain;
        }
        extents.push((output_id, new, controls));
    }

    for (id, extent, controls) in extents {
        if let Some(controls) = controls {
            let slot = extent
                .scrollbar_controls_index()
                .expect("preserved scrollbar slot");
            tree.scrollbar_controls[slot] = controls;
        }
        tree.boxes[id.index()].scroll_extent = extent;
    }
    let root_extent = &mut tree.boxes[root.index()].scroll_extent;
    tree.viewport_scroll = clamp(root, root_extent);
    if tree.viewport_scroll != root_extent.applied_offset {
        apply_scroll_offset(
            root_extent,
            &mut tree.scrollbar_controls,
            tree.viewport_scroll,
        );
    }
    for &id in previous.keys() {
        let geometry = &mut tree.boxes[world.boxes.index_of(id)].geometry;
        geometry.establishes_positioned_containing_block =
            world.establishes_positioned_containing_block(id);
        geometry.establishes_fixed_containing_block = world.establishes_fixed_containing_block(id);
    }
    let visited = scroll.update_visual_branches(&mut tree.boxes, &transforms);
    let (root_geometry, root_overflow) = overflow.geometry_and_overflow(root.index());
    tree.content_size = content_size(
        viewport,
        world.boxes[world.root].final_layout.location,
        root_geometry.resolved_transform,
        root_overflow,
        root_geometry.margin_box,
    );
    if moli_trace::cpu_profile_enabled() {
        tracing::info!(
            target: "moli_cpu_profile",
            stage = "screen_spatial_update",
            visited,
            overflow_boxes = affected.len(),
            transforms = transforms.len(),
            boxes = tree.boxes.len(),
        );
    }
    true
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
        for (index, (((layout_box, geometry), scroll_extent), space)) in tree
            .boxes
            .iter_mut()
            .zip(self.boxes)
            .zip(self.scroll_extents)
            .zip(self.coordinate_spaces)
            .enumerate()
        {
            layout_box.geometry.layout_origin_in_document = geometry.layout_origin_in_document;
            layout_box.geometry.establishes_positioned_containing_block =
                geometry.establishes_positioned_containing_block;
            layout_box.geometry.establishes_fixed_containing_block =
                geometry.establishes_fixed_containing_block;
            if let (Some(before), Some(after)) = (
                layout_box.scroll_extent.scrollbar_controls_index(),
                scroll_extent.scrollbar_controls_index(),
            ) {
                let previous = &tree.scrollbar_controls[before];
                scrollbar_controls[after].paint_order = previous.paint_order;
                scrollbar_controls[after].clip_chain = previous.clip_chain;
            }
            layout_box.scroll_extent = scroll_extent;
            let id = LayoutOutputBoxId::from_index(index);
            layout_box.coordinate_space = if let Some(scroll) = &scroll_projection {
                scroll.freeze_space(id, space, self.viewport_scroll)
            } else {
                space.in_viewport(id, self.viewport_scroll)
            };
        }
        tree.scrollbar_controls = scrollbar_controls;
        tree.viewport_scroll = self.viewport_scroll;
        tree.content_size = content_size;
        tree.scroll_projection = scroll_projection;
    }
}
