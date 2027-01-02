//! Scroll-into-view and intersection geometry derived from the retained tree.

use std::{collections::HashSet, fmt::Debug, hash::Hash};

use super::{
    model::{
        LayoutClipChainId, LayoutClipKind, LayoutFragmentId, LayoutFragmentKind, LayoutOutputBoxId,
        LayoutQuad, LayoutRect, LayoutTransform2D,
    },
    query::{
        LayoutIntersectionClip, LayoutIntersectionGeometry, LayoutScrollContainerMetrics,
        LayoutScrollInput, LayoutScrollIntoViewGeometry,
    },
    tree::FrozenLayoutTree,
};

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    /// Ordered scroll inputs from the hit box through this document's viewport.
    pub fn wheel_scroll_chain_for_source(&self, source: N) -> Vec<LayoutScrollInput<N>> {
        let view = self.source_view(source);
        let start = view.tree.source_output(source).and_then(|output| {
            output
                .principal_box
                .or_else(|| {
                    output
                        .fragments
                        .iter()
                        .find_map(|&id| view.tree.fragment_box(id))
                })
                .or_else(|| output.scroll_proxy_boxes.first().copied())
        });
        let mut seen = HashSet::new();
        view.ancestor_origins(Some(start.unwrap_or(view.tree.root_box)))
            .flat_map(|(tree, start)| {
                tree.layout_ancestor_ids(start)
                    .filter_map(move |id| tree.scroll_input_for_box(id))
                    .filter(move |input| !input.is_viewport || std::ptr::eq(tree, self))
            })
            .filter(|input| seen.insert(input.source))
            .collect()
    }

    pub fn scroll_into_view_geometry_for_source(
        &self,
        source: N,
    ) -> Option<LayoutScrollIntoViewGeometry<N>> {
        let view = self.source_view(source);
        let mut geometry = view.tree.local_scroll_into_view(source)?;
        for embedding in view.embeddings.iter().rev() {
            let space = embedding.placement()?.css_space;
            for quad in &mut geometry.target_rects {
                *quad = space.local_to_viewport.map_quad(*quad);
            }
            // The synthetic containing block is a viewport for CSS layout.
            // Scrolling can continue at the enclosing SVG box's CSS ancestors.
            geometry
                .scroll_containers
                .retain(|container| container.source != embedding.child.tree.source_root());
            for container in &mut geometry.scroll_containers {
                container.metrics.place_in_viewport(space);
            }
            if let Some(outer) = embedding.parent.local_scroll_into_view(embedding.svg) {
                geometry.scroll_containers.extend(outer.scroll_containers);
            }
        }
        Some(geometry)
    }

    fn local_scroll_into_view(&self, source: N) -> Option<LayoutScrollIntoViewGeometry<N>> {
        let output = self.source_output(source)?;
        let (target_box, target_rects) = if let Some(box_id) = output.principal_box {
            let mut rects = self.client_rects_for_output(&output);
            if rects.is_empty() {
                rects = self.content_quads_for_output(&output);
            }
            (box_id, rects)
        } else if let Some(box_id) = output
            .fragments
            .iter()
            .find_map(|fragment| self.fragment_box(*fragment))
        {
            (box_id, self.content_quads_for_output(&output))
        } else if let Some(object) = output
            .object_geometry
            .first()
            .and_then(|&index| self.object_geometry.get(index))
        {
            (object.owner, self.content_quads_for_output(&output))
        } else {
            output.scroll_proxy_boxes.iter().find_map(|box_id| {
                let rects = self.scroll_target_rects_for_box(*box_id);
                (!rects.is_empty()).then_some((*box_id, rects))
            })?
        };
        if target_rects.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let mut scroll_containers = Vec::new();
        for box_id in self.layout_ancestor_ids(target_box).skip(1) {
            let extent = self.scroll_extent(box_id)?;
            if (extent.is_scroll_container || box_id == self.root_box)
                && let Some(container_source) = self
                    .boxes
                    .get(box_id.index())
                    .and_then(|layout_box| layout_box.geometry_source)
                && seen.insert(container_source)
                && let Some(metrics) = self.local_element_metrics(container_source, &mut |_| true)
            {
                scroll_containers.push(LayoutScrollContainerMetrics {
                    source: container_source,
                    metrics,
                });
            }
        }
        Some(LayoutScrollIntoViewGeometry {
            target_rects,
            scroll_containers,
        })
    }

    fn fragment_box(&self, fragment: LayoutFragmentId) -> Option<LayoutOutputBoxId> {
        match self.fragment(fragment)?.kind {
            LayoutFragmentKind::Box { box_id }
            | LayoutFragmentKind::InlineBox { box_id, .. }
            | LayoutFragmentKind::Text { box_id, .. } => Some(box_id),
            LayoutFragmentKind::Line { .. } => None,
        }
    }

    fn scroll_target_rects_for_box(&self, box_id: LayoutOutputBoxId) -> Vec<LayoutQuad> {
        let Some(geometry) = self.box_geometry(box_id) else {
            return Vec::new();
        };
        let rects = geometry
            .fragments
            .iter()
            .filter_map(|fragment| self.fragment(*fragment))
            .filter(|fragment| match fragment.kind {
                LayoutFragmentKind::Box {
                    box_id: fragment_box,
                }
                | LayoutFragmentKind::InlineBox {
                    box_id: fragment_box,
                    ..
                }
                | LayoutFragmentKind::Text {
                    box_id: fragment_box,
                    ..
                } => fragment_box == box_id,
                LayoutFragmentKind::Line { .. } => false,
            })
            .filter_map(|fragment| {
                self.coordinate_space(fragment.coordinate_space)
                    .map(|space| space.local_to_viewport.map_rect(fragment.rect))
            })
            .collect::<Vec<_>>();
        if !rects.is_empty() {
            return rects;
        }
        self.coordinate_space(geometry.coordinate_space)
            .map(|space| vec![space.local_to_viewport.map_rect(geometry.border_box)])
            .unwrap_or_default()
    }

    pub fn intersection_geometry(
        &self,
        target: N,
        root: Option<N>,
    ) -> Option<LayoutIntersectionGeometry> {
        let view = self.source_view(target);
        let mut tree = view.tree;
        let output = tree.geometry_output(target).unwrap_or_default();
        let mut target_rects = tree.client_rects_for_output(&output);
        let target_box = output.principal_box;
        let target_visible = target_box
            .and_then(|id| tree.box_geometry(id))
            .is_some_and(|geometry| geometry.visible);
        let root_in_tree = |tree: &Self| {
            root.and_then(|source| tree.local_principal_box_for_source(source))
                .map(|layout_box| layout_box.id)
        };
        let mut scope_target = target_box;
        let mut root_box = root_in_tree(tree);
        let mut ancestor_clips = Vec::new();
        let mut to_viewport = LayoutTransform2D::IDENTITY;
        tree.append_intersection_clips(
            &mut ancestor_clips,
            &output.fragments,
            scope_target,
            root_box,
        );

        for embedding in view.embeddings.iter().rev() {
            let placement = embedding.placement()?;
            let svg_to_parent = placement.svg_to_parent;
            let to_parent = placement.css_space.local_to_viewport;
            if root_box.is_some() {
                // Once the root is reached, the remaining embeddings only
                // project the reported rectangles into the Document viewport.
                to_viewport = to_parent.concatenate(to_viewport);
                continue;
            }
            for quad in &mut target_rects {
                *quad = to_parent.map_quad(*quad);
            }
            for clip in &mut ancestor_clips {
                clip.to_root_viewport = to_parent.concatenate(clip.to_root_viewport);
            }
            ancestor_clips.extend(
                embedding
                    .child
                    .svg_ancestor_clips
                    .iter()
                    .rev()
                    .filter(|clip| !clip.is_svg_root || root != Some(embedding.svg))
                    .map(|clip| LayoutIntersectionClip {
                        rect: clip.rect,
                        to_root_viewport: svg_to_parent,
                        is_scrollport: false,
                    }),
            );
            let viewport = placement.viewport;
            if viewport.clips_overflow && root != Some(embedding.svg) {
                ancestor_clips.push(LayoutIntersectionClip {
                    rect: LayoutTransform2D::IDENTITY.map_rect(LayoutRect::new(
                        0.0,
                        0.0,
                        viewport.size.width,
                        viewport.size.height,
                    )),
                    to_root_viewport: svg_to_parent,
                    is_scrollport: false,
                });
            }
            tree = embedding.parent;
            scope_target = Some(viewport.owner);
            root_box = root_in_tree(tree);
            tree.append_intersection_clips(&mut ancestor_clips, &[], scope_target, root_box);
        }

        let root_is_layout_ancestor = match (scope_target, root_box, root) {
            (_, _, None) => true,
            (Some(target_box), Some(root_box), Some(_)) => {
                tree.box_is_layout_descendant_of(target_box, root_box)
            }
            _ => false,
        };
        let (root_rect, root_is_scroll_container) = match root_box {
            Some(id) => {
                let geometry = tree.box_geometry(id)?;
                let extent = tree.scroll_extent(id)?;
                let space = tree.coordinate_space(geometry.coordinate_space)?;
                let rect = if extent.clips_overflow {
                    extent.scrollport
                } else {
                    geometry.border_box
                };
                (
                    space.local_to_viewport.map_rect(rect),
                    extent.is_scroll_container,
                )
            }
            None if root.is_none() => {
                let extent = tree.scroll_extent(tree.root_box)?;
                (
                    LayoutTransform2D::IDENTITY.map_rect(extent.scrollport),
                    extent.is_scroll_container,
                )
            }
            None => (
                LayoutTransform2D::IDENTITY.map_rect(LayoutRect::ZERO),
                false,
            ),
        };
        Some(LayoutIntersectionGeometry {
            target_rects,
            root_rect,
            ancestor_clips,
            to_viewport,
            target_has_layout: target_box.is_some(),
            target_visible,
            root_is_scroll_container,
            root_is_layout_ancestor,
        })
    }

    fn append_intersection_clips(
        &self,
        ancestor_clips: &mut Vec<LayoutIntersectionClip>,
        fragments: &[LayoutFragmentId],
        target_box: Option<LayoutOutputBoxId>,
        root_box: Option<LayoutOutputBoxId>,
    ) {
        let root_clip = root_box
            .and_then(|root_box| self.box_geometry(root_box))
            .and_then(|geometry| geometry.clip_chain);
        let mut clip_ids = HashSet::new();
        let mut add_clip_chain = |mut clip: Option<LayoutClipChainId>| {
            while let Some(id) = clip {
                let Some(node) = self.clip_chain.get(id.index()) else {
                    break;
                };
                // The root rectangle handles its own overflow. Its border-box
                // clip chain also marks where clips on the root and its
                // ancestors stop contributing to the observation.
                if node.kind == LayoutClipKind::Viewport
                    || Some(id) == root_clip
                    || (root_box.is_some() && node.kind.owner() == root_box)
                {
                    break;
                }
                if clip_ids.insert(id)
                    && let Some(space) = self.coordinate_space(node.coordinate_space)
                {
                    let is_scrollport = match node.kind {
                        LayoutClipKind::Overflow(owner) => self
                            .scroll_extent(owner)
                            .is_some_and(|extent| extent.is_scroll_container),
                        _ => false,
                    };
                    ancestor_clips.push(LayoutIntersectionClip {
                        rect: space.local_to_viewport.map_rect(node.rect),
                        to_root_viewport: LayoutTransform2D::IDENTITY,
                        is_scrollport,
                    });
                }
                clip = node.parent;
            }
        };
        for fragment in fragments.iter().filter_map(|id| self.fragment(*id)) {
            add_clip_chain(fragment.clip_chain);
        }
        if fragments.is_empty()
            && let Some(target_box) = target_box
            && let Some(geometry) = self.box_geometry(target_box)
        {
            add_clip_chain(geometry.clip_chain);
        }
    }

    fn layout_ancestor_ids(
        &self,
        start: LayoutOutputBoxId,
    ) -> impl Iterator<Item = LayoutOutputBoxId> + '_ {
        std::iter::successors(Some(start), |&id| {
            let geometry = self.box_geometry(id)?;
            geometry.layout_parent.or(geometry.parent)
        })
    }

    fn box_is_layout_descendant_of(
        &self,
        candidate: LayoutOutputBoxId,
        ancestor: LayoutOutputBoxId,
    ) -> bool {
        self.layout_ancestor_ids(candidate).any(|id| id == ancestor)
    }
}
