//! Numeric parent edges retained with a frozen geometry publication.

use std::{collections::HashSet, num::NonZeroU32};

use super::coordinates::{BoxPlacement, layout_translation};
use crate::{
    FrozenCoordinateSpace, FrozenLayoutBox, LayoutOutputBoxId, LayoutPoint, LayoutTransform2D,
    layout_tree::LayoutCoordinateSpace, style::ResolvedLayoutTransform,
};

#[derive(Clone, Default)]
struct SpatialNode {
    first_child: Option<NonZeroU32>,
    next_sibling: Option<NonZeroU32>,
    viewport_anchored: bool,
}

pub(super) struct SpatialTree {
    nodes: Box<[SpatialNode]>,
}

impl SpatialTree {
    pub(super) fn new(placements: &[BoxPlacement]) -> Option<Self> {
        let mut nodes = vec![SpatialNode::default(); placements.len()];
        let mut roots = Vec::new();
        for (index, placement) in placements.iter().enumerate().rev() {
            if let Some(parent) = placement.parent {
                nodes[index].next_sibling = nodes.get(parent.index())?.first_child;
                let link = u32::try_from(index + 1).expect("spatial box fits the dense ID space");
                nodes[parent.index()].first_child = NonZeroU32::new(link);
            } else {
                nodes[index].viewport_anchored = placement.fixed;
                roots.push(index);
            }
        }
        let mut tree = Self {
            nodes: nodes.into_boxed_slice(),
        };
        while let Some(index) = roots.pop() {
            let anchored = tree.nodes[index].viewport_anchored;
            let mut child = tree.nodes[index].first_child;
            while let Some(link) = child {
                let index = link.get() as usize - 1;
                tree.nodes[index].viewport_anchored = anchored;
                roots.push(index);
                child = tree.nodes[index].next_sibling;
            }
        }
        Some(tree)
    }

    pub(super) fn freeze(
        &self,
        id: LayoutOutputBoxId,
        space: LayoutCoordinateSpace,
        viewport_scroll: LayoutPoint,
    ) -> FrozenCoordinateSpace {
        let scroll = if self.viewport_anchored(id) {
            viewport_scroll
        } else {
            LayoutPoint::ZERO
        };
        space.in_viewport(id, scroll)
    }

    pub(super) fn viewport_anchored(&self, id: LayoutOutputBoxId) -> bool {
        self.nodes[id.index()].viewport_anchored
    }

    pub(super) fn viewport_translation(&self, index: usize, scroll: LayoutPoint) -> [f64; 2] {
        if self.nodes[index].viewport_anchored {
            [0.0, 0.0]
        } else {
            [-f64::from(scroll.x), -f64::from(scroll.y)]
        }
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        std::mem::size_of_val(self.nodes.as_ref())
    }

    pub(super) fn update_transforms<N>(
        &self,
        placements: &mut [BoxPlacement],
        boxes: &mut [FrozenLayoutBox<N>],
        root: LayoutOutputBoxId,
        transforms: &[(LayoutOutputBoxId, ResolvedLayoutTransform)],
    ) -> usize {
        let changed: HashSet<_> = transforms.iter().map(|(id, _)| *id).collect();
        let mut branches = Vec::with_capacity(transforms.len());
        for &(id, transform) in transforms {
            placements[id.index()].transform = transform;
            let mut ancestor = placements[id.index()].parent;
            while let Some(parent) = ancestor {
                if changed.contains(&parent) {
                    break;
                }
                ancestor = placements[parent.index()].parent;
            }
            if ancestor.is_none() {
                branches.push(id.index());
            }
        }

        let mut visited = 0;
        while let Some(index) = branches.pop() {
            let placement = placements[index];
            let parent = placement.parent.map_or(LayoutTransform2D::IDENTITY, |id| {
                boxes[id.index()].coordinate_space.local_to_viewport
            });
            let offset = placement
                .parent
                .filter(|&id| id != root)
                .map_or(LayoutPoint::ZERO, |id| {
                    boxes[id.index()].scroll_extent.applied_offset
                });
            let local = layout_translation(placement.location, offset)
                .concatenate(placement.transform.transform);
            // Both matrices are in this branch's shared document or viewport
            // basis before the current root offset is applied to queries.
            boxes[index].coordinate_space.local_to_viewport = parent.concatenate(local);
            visited += 1;

            let mut child = self.nodes[index].first_child;
            while let Some(link) = child {
                let index = link.get() as usize - 1;
                branches.push(index);
                child = self.nodes[index].next_sibling;
            }
        }
        visited
    }
}
