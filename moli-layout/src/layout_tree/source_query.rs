//! CSSOM box, range, element-metric, and source-provenance projections.

use std::{collections::HashMap, fmt::Debug, hash::Hash, ops::Range, sync::atomic::Ordering};

use crate::LayoutPosition;

use super::{
    model::{
        LayoutBoxGeometry, LayoutBoxModel, LayoutCoordinateSpaceId, LayoutFragment,
        LayoutFragmentBoxModel, LayoutFragmentId, LayoutFragmentKind, LayoutOutputBoxId,
        LayoutPoint, LayoutQuad, LayoutRect, LayoutResolvedGridTracks, LayoutSize,
        LayoutTransform2D, LayoutUsedInsets, LayoutUsedSize,
    },
    query::{
        EventRelativePosition, LayoutElementMetrics, LayoutNodeOutput, LayoutResizeObserverMetrics,
        LayoutResizeObserverSize, LayoutScrollInput,
    },
    source_view::LayoutSourceView,
    tree::{CssSizingBox, FrozenLayoutBox, FrozenLayoutTree},
};

#[cfg(test)]
thread_local! {
    static SOURCE_OUTPUT_BOX_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct InlineOffsetGeometry {
    layout_origin_in_document: LayoutPoint,
    border_origin_in_viewport_ignoring_css_transforms: LayoutPoint,
    size: LayoutSize,
}

/// Containing-block-wide anonymous wrapper derived for a contiguous run of
/// in-flow block children promoted out of a split inline element.
#[derive(Clone, Copy, Debug)]
struct SplitInlineBlockWrapper {
    coordinate_space: LayoutCoordinateSpaceId,
    scrolled_local: LayoutRect,
    document_border: LayoutRect,
    viewport_origin_ignoring_transforms: LayoutPoint,
}

enum SplitInlineCssomItem<'a> {
    Inline(&'a LayoutFragment),
    Wrapper(SplitInlineBlockWrapper),
    FallbackBox(&'a LayoutFragment),
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    /// Derives box provenance within this storage tree. Use `source_view` for
    /// Document queries so the returned IDs are paired with their actual owner.
    ///
    /// Ordinary sources need only the box's provenance. Split inline geometry
    /// also follows the recorded construction order for that source.
    pub fn source_output(&self, source: N) -> Option<LayoutNodeOutput> {
        // Source-backed boxes are unique. Only split inline continuations
        // share geometry with a principal, and their group already includes
        // the principal and any promoted blocks in construction order.
        let principal = self.local_principal_box_for_source(source);
        let mut output = LayoutNodeOutput {
            principal_box: principal.map(|layout_box| layout_box.id),
            ..Default::default()
        };
        let mut found = principal.is_some();
        if let Some(boxes) = self.split_inline_boxes.get(&source) {
            for id in boxes {
                self.extend_source_fragments(&self.boxes[id.index()], &mut output);
            }
            found = true;
        } else if let Some(layout_box) = principal {
            self.extend_source_fragments(layout_box, &mut output);
        }
        for (proxy_source, box_id) in &self.scroll_proxy_links {
            if *proxy_source == source {
                output.scroll_proxy_boxes.push(*box_id);
                found = true;
            }
        }
        for (index, object) in self.object_geometry.iter().enumerate() {
            if object.source == source {
                output.object_geometry.push(index);
                found = true;
            }
        }
        found.then_some(output)
    }

    /// Builds provenance only for this operation's requested sources. Absent
    /// sources remain explicit None entries. Split inlines follow their
    /// construction order in both the batched and direct queries.
    pub(super) fn source_outputs(&self, outputs: &mut HashMap<N, Option<LayoutNodeOutput>>) {
        for (index, object) in self.object_geometry.iter().enumerate() {
            if let Some(output) = outputs.get_mut(&object.source) {
                output.get_or_insert_default().object_geometry.push(index);
            }
        }
        for layout_box in &self.boxes {
            #[cfg(test)]
            SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(count.get() + 1));
            if let Some(output) = layout_box
                .principal_source
                .and_then(|source| outputs.get_mut(&source))
            {
                output.get_or_insert_default().principal_box = Some(layout_box.id);
            }
            if let Some(source) = layout_box.geometry_source
                && let Some(output) = outputs.get_mut(&source)
                && !self.split_inline_boxes.contains_key(&source)
            {
                self.extend_source_fragments(layout_box, output.get_or_insert_default());
            }
        }
        for (source, boxes) in &self.split_inline_boxes {
            if let Some(output) = outputs.get_mut(source) {
                let output = output.get_or_insert_default();
                for id in boxes {
                    self.extend_source_fragments(&self.boxes[id.index()], output);
                }
            }
        }
        for (source, box_id) in &self.scroll_proxy_links {
            if let Some(output) = outputs.get_mut(source) {
                output
                    .get_or_insert_default()
                    .scroll_proxy_boxes
                    .push(*box_id);
            }
        }
    }

    fn extend_source_fragments(
        &self,
        layout_box: &FrozenLayoutBox<N>,
        output: &mut LayoutNodeOutput,
    ) {
        output
            .fragments
            .extend(layout_box.fragments.iter().copied().filter(|id| {
                self.fragment(*id).is_some_and(|fragment| {
                    !matches!(fragment.kind, LayoutFragmentKind::Line { .. })
                })
            }));
    }

    pub fn element_metrics_for_source(&self, source: N) -> Option<LayoutElementMetrics<N>> {
        self.element_metrics_for_source_with_offset_parent_filter(source, |_| true)
    }

    pub(super) fn offset_size_for_source(&self, source: N) -> Option<LayoutSize> {
        let (tree, layout_box) = self.principal_box_for_source(source)?;
        let inline = if tree.split_inline_boxes.contains_key(&source) {
            let output = tree.source_output(source)?;
            tree.inline_offset_geometry(layout_box.id, &output.fragments)
        } else {
            // Inline box fragments are registered on the box they belong to.
            tree.inline_offset_geometry(layout_box.id, &layout_box.fragments)
        };
        let size = offset_border_box_size(layout_box, inline);
        Some(CssomAbsoluteZoom::new(layout_box.effective_zoom).size(size))
    }

    /// Returns the principal CSS box and the tree that owns its local box IDs.
    pub fn principal_box_for_source(&self, source: N) -> Option<(&Self, &FrozenLayoutBox<N>)> {
        self.source_view(source).principal_box()
    }

    /// HTML image principals and their outer SVG viewport, if any.
    pub fn image_box_sources(&self) -> impl Iterator<Item = (N, Option<N>)> + '_ {
        self.css_layout_trees()
            .flat_map(|(tree, root)| tree.image_sources.iter().map(move |&source| (source, root)))
    }

    pub(super) fn local_principal_box_for_source(&self, source: N) -> Option<&FrozenLayoutBox<N>> {
        // CSSOM often queries siblings in order, with text and anonymous
        // boxes in between. Limit the lookahead so a jump back to the root
        // stays cheap. Each box is visited at most once on a miss.
        const LOOKAHEAD: usize = 8;
        let last = self.last_principal_index.load(Ordering::Relaxed);
        let (prefix, suffix) = self.boxes.split_at(last.min(self.boxes.len()));
        let (nearby, rest) = suffix.split_at(LOOKAHEAD.min(suffix.len()));
        let hit = nearby.iter().chain(prefix).chain(rest).find(|layout_box| {
            #[cfg(test)]
            SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(count.get() + 1));
            layout_box.principal_source == Some(source)
        });
        // A principal is unique. Concurrent reads can change the search
        // order, never the result, so no publication barrier is needed.
        self.last_principal_index
            .store(hit.map_or(0, |b| b.id.index()), Ordering::Relaxed);
        hit
    }

    /// CSS pixel ranges for the actual scrollers in this screen projection.
    /// Reuse the projection's source list so callers need no document scan.
    pub fn projected_scroll_inputs(&self) -> impl Iterator<Item = LayoutScrollInput<N>> + '_ {
        self.scroll_projection.iter().flat_map(|projection| {
            projection
                .scroll_sources
                .iter()
                .filter_map(|&(id, _)| self.scroll_input_for_box(id))
        })
    }

    pub fn scroll_input_for_source(&self, source: N) -> Option<LayoutScrollInput<N>> {
        let (tree, layout_box) = self.principal_box_for_source(source)?;
        tree.scroll_input_for_box(layout_box.id)
    }

    pub(super) fn scroll_input_for_box(
        &self,
        id: LayoutOutputBoxId,
    ) -> Option<LayoutScrollInput<N>> {
        let layout_box = self.boxes.get(id.index())?;
        let extent = &layout_box.scroll_extent;
        let is_viewport = id == self.root_box;
        if !is_viewport && !extent.is_scroll_container {
            return None;
        }
        let unzoom = CssomAbsoluteZoom::new(layout_box.geometry.effective_zoom);
        Some(LayoutScrollInput {
            source: layout_box.geometry_source?,
            minimum_offset: unzoom.point(extent.minimum_offset),
            maximum_offset: unzoom.point(extent.maximum_offset),
            allows_user_scroll: [extent.allows_user_scroll_x, extent.allows_user_scroll_y],
            allows_scroll_chaining: extent.allows_scroll_chaining,
            is_viewport,
        })
    }

    /// ResizeObserver's CSS-box sizes, interpreted using only metadata and
    /// geometry from this snapshot. Non-replaced inline and suppressed sources
    /// have no applicable CSS sizing box and produce no measurement here.
    pub fn resize_observer_metrics_for_source(
        &self,
        source: N,
    ) -> Option<LayoutResizeObserverMetrics> {
        let (_, layout_box) = self.principal_box_for_source(source)?;
        // Embedded CSS paint snapshots have their own raster scale. Observers
        // use the device scale of the containing Document publication.
        layout_box.resize_observer_metrics(f64::from(self.viewport.device_pixel_ratio))
    }

    /// Physical and logical CSSOM sizes from this snapshot's sizing box,
    /// without transforms, integer rounding, or absolute CSS zoom. A source
    /// without an applicable principal box keeps its computed value.
    pub fn used_size_for_source(&self, source: N) -> Option<LayoutUsedSize> {
        let (_, layout_box) = self.principal_box_for_source(source)?;
        layout_box.used_size()
    }

    /// Published absolute/fixed offsets, with both automatic and specified
    /// edges from the same layout. Never consult viewport-space client rects.
    pub fn used_insets_for_source(&self, source: N) -> Option<LayoutUsedInsets> {
        let (_, item) = self.principal_box_for_source(source)?;
        item.positioned_insets
    }

    /// Percentage basis for in-flow offsets. Relative positioning uses the
    /// formatting parent's content box; sticky uses its nearest scroll container.
    pub fn in_flow_inset_basis_for_source(&self, source: N) -> Option<LayoutSize> {
        let (tree, item) = self.principal_box_for_source(source)?;
        let containing = match item.position {
            LayoutPosition::Relative => {
                // A non-replaced inline has no sizing box for relative offsets.
                // Sticky percentages depend on the scroller even for inlines.
                item.css_sizing?;
                item.layout_parent
            }
            LayoutPosition::Sticky => {
                std::iter::successors(item.parent, |id| tree.boxes[id.index()].parent)
                    .find(|id| tree.boxes[id.index()].scroll_extent.is_scroll_container)
                    .filter(|&id| id != tree.root_box)
            }
            _ => return None,
        };
        let size = if let Some(id) = containing {
            let content = tree.boxes[id.index()].content_box;
            LayoutSize::new(content.width, content.height)
        } else {
            LayoutSize::new(
                tree.viewport.css_width as f32,
                tree.viewport.css_height as f32,
            )
        };
        Some(CssomAbsoluteZoom::new(item.effective_zoom).size(size))
    }

    /// Physical margins from the same untransformed layout as the used size.
    /// An over-contracted margin box loses its right edge when clamped to zero.
    pub fn used_horizontal_margins_for_source(&self, source: N) -> Option<(f32, f32)> {
        let (_, item) = self.principal_box_for_source(source)?;
        item.css_sizing?;
        if item.margin_box.width == 0.0 {
            return None;
        }
        let unzoom = CssomAbsoluteZoom::new(item.effective_zoom);
        Some((
            unzoom.scalar(item.border_box.x - item.margin_box.x),
            unzoom.scalar(item.margin_box.right() - item.border_box.right()),
        ))
    }

    /// A clamped margin box cannot supply its trailing margin.
    pub fn used_vertical_margins_for_source(&self, source: N) -> Option<(f32, f32)> {
        let (_, item) = self.principal_box_for_source(source)?;
        item.css_sizing?;
        if item.margin_box.height == 0.0 {
            return None;
        }
        let unzoom = CssomAbsoluteZoom::new(item.effective_zoom);
        Some((
            unzoom.scalar(item.border_box.y - item.margin_box.y),
            unzoom.scalar(item.margin_box.bottom() - item.border_box.bottom()),
        ))
    }

    /// Percentages on grid items use the inline size of their grid area.
    /// The layout already resolved this basis, including any implicit tracks.
    pub fn used_padding_for_source(&self, source: N) -> Option<LayoutUsedInsets> {
        let (_, item) = self.principal_box_for_source(source)?;
        item.css_sizing?;
        let unzoom = CssomAbsoluteZoom::new(item.effective_zoom);
        let outer = item.padding_box;
        let inner = item.content_box;
        Some(LayoutUsedInsets {
            left: unzoom.scalar(inner.x - outer.x),
            right: unzoom.scalar(outer.right() - inner.right()),
            top: unzoom.scalar(inner.y - outer.y),
            bottom: unzoom.scalar(outer.bottom() - inner.bottom()),
        })
    }

    /// Derives all applicable sizing boxes in one pass. A batch consumer may
    /// collect this into an operation-local lookup; no index is retained by
    /// the frozen tree, and no DOM or style input is consulted.
    pub fn used_sizes(&self) -> impl Iterator<Item = (N, LayoutUsedSize)> + '_ {
        self.css_layout_trees()
            .flat_map(|(tree, _)| tree.boxes.iter())
            .filter_map(|layout_box| Some((layout_box.principal_source?, layout_box.used_size()?)))
    }

    /// Returns the exact unprojected content box produced for a source's
    /// principal layout box.
    ///
    /// Embedded browsing contexts use this as their LocalFrameView size. The
    /// value deliberately comes from used layout geometry rather than
    /// authored width/height CSS, and therefore remains correct for
    /// percentages, `calc()`, box sizing, borders, padding, and transforms.
    pub fn local_content_box_for_source(&self, source: N) -> Option<LayoutRect> {
        let (_, layout_box) = self.principal_box_for_source(source)?;
        Some(layout_box.content_box)
    }

    /// Resolves CSSOM View element metrics while allowing the renderer to hide
    /// flat-tree ancestors that do not belong to the queried element's
    /// ancestor tree scopes.
    ///
    /// Shadow DOM tree-scope visibility is an HTML/DOM concern, not a CSS box
    /// tree concern. The frozen tree therefore retains the complete box chain
    /// and lets its short-lived consumer supply that one predicate. Geometry
    /// is still derived wholly from this pass; no live layout state is read or
    /// retained here.
    pub fn element_metrics_for_source_with_offset_parent_filter(
        &self,
        source: N,
        mut offset_parent_is_exposed: impl FnMut(N) -> bool,
    ) -> Option<LayoutElementMetrics<N>> {
        let view = self.source_view(source);
        let mut metrics = view
            .tree
            .local_element_metrics(source, &mut offset_parent_is_exposed)?;
        if !view.embeddings.is_empty() {
            metrics.place_in_viewport(view.viewport_space()?);
        }
        Some(metrics)
    }

    pub(super) fn local_element_metrics(
        &self,
        source: N,
        offset_parent_is_exposed: &mut impl FnMut(N) -> bool,
    ) -> Option<LayoutElementMetrics<N>> {
        let output = self.source_output(source)?;
        let box_id = output.principal_box?;
        let geometry = self.box_geometry(box_id)?;
        let extent = self.scroll_extent(box_id)?;
        let coordinate_space = self.coordinate_space(geometry.coordinate_space)?;
        let is_root = box_id == self.root_box;
        let offset_parent_id = self.offset_parent_box(box_id, offset_parent_is_exposed);
        let offset_parent = offset_parent_id.and_then(|id| {
            self.boxes
                .get(id.index())
                .and_then(|layout_box| layout_box.geometry_source)
        });
        let offset_parent_origin = offset_parent_id
            .and_then(|id| self.box_geometry(id))
            .map(|parent| {
                if parent.is_body_element {
                    if parent.position == LayoutPosition::Static {
                        LayoutPoint::ZERO
                    } else {
                        parent.layout_origin_in_document
                    }
                } else {
                    LayoutPoint::new(
                        parent.layout_origin_in_document.x + parent.padding_box.x,
                        parent.layout_origin_in_document.y + parent.padding_box.y,
                    )
                }
            })
            .unwrap_or(LayoutPoint::ZERO);
        let inline_offset_geometry = self.inline_offset_geometry(box_id, &output.fragments);
        let layout_origin = inline_offset_geometry
            .map(|geometry| geometry.layout_origin_in_document)
            .unwrap_or(geometry.layout_origin_in_document);
        let offset_size = offset_border_box_size(geometry, inline_offset_geometry);
        let border_origin_in_viewport_ignoring_css_transforms = inline_offset_geometry
            .map(|geometry| geometry.border_origin_in_viewport_ignoring_css_transforms)
            .unwrap_or_else(|| {
                coordinate_space
                    .local_to_viewport_ignoring_css_transforms
                    .map_point(LayoutPoint::new(
                        geometry.border_box.x,
                        geometry.border_box.y,
                    ))
            });
        let unzoom = CssomAbsoluteZoom::new(geometry.effective_zoom);
        let scrollport_size = LayoutSize::new(extent.scrollport.width, extent.scrollport.height);
        let (client_size, scrollport_size) = if is_root {
            // The CSS viewport owns the root client size even when the
            // mobile frame shows a smaller part of the layout.
            let client_size = LayoutSize::new(
                self.viewport.css_width as f32,
                self.viewport.css_height as f32,
            );
            (client_size, scrollport_size)
        } else {
            let size = unzoom.size(scrollport_size);
            (size, size)
        };
        Some(LayoutElementMetrics {
            offset_parent,
            offset_position: unzoom.point(LayoutPoint::new(
                layout_origin.x - offset_parent_origin.x,
                layout_origin.y - offset_parent_origin.y,
            )),
            border_origin_in_viewport_ignoring_css_transforms,
            offset_size: unzoom.size(offset_size),
            content_size: unzoom.size(LayoutSize::new(
                geometry.content_box.width,
                geometry.content_box.height,
            )),
            client_size,
            client_border: unzoom.point(LayoutPoint::new(
                if is_root {
                    0.0
                } else {
                    extent.scrollport.x - geometry.border_box.x
                },
                if is_root {
                    0.0
                } else {
                    extent.scrollport.y - geometry.border_box.y
                },
            )),
            scroll_size: unzoom.size(extent.scroll_size),
            scroll_offset: unzoom.point(extent.applied_offset),
            minimum_scroll_offset: unzoom.point(extent.minimum_offset),
            maximum_scroll_offset: unzoom.point(extent.maximum_offset),
            scrollport_size,
            scrollport: if is_root {
                LayoutTransform2D::IDENTITY.map_rect(extent.scrollport)
            } else {
                coordinate_space
                    .local_to_viewport
                    .map_rect(extent.scrollport)
            },
            scrollable_overflow: coordinate_space
                .local_to_viewport
                .map_rect(extent.scrollable_overflow),
            is_scroll_container: extent.is_scroll_container,
            allows_user_scroll_x: extent.allows_user_scroll_x,
            allows_user_scroll_y: extent.allows_user_scroll_y,
            clips_overflow: extent.clips_overflow,
            visible: geometry.visible,
            pointer_events: geometry.pointer_events,
        })
    }

    /// Returns used Grid tracks from the same frozen epoch as other CSSOM
    /// geometry, normalized out of the container's effective CSS zoom.
    pub fn used_grid_tracks_for_source(&self, source: N) -> Option<LayoutResolvedGridTracks> {
        let (_, layout_box) = self.principal_box_for_source(source)?;
        let mut grid = layout_box.resolved_grid_tracks.as_deref()?.clone();
        let unzoom = CssomAbsoluteZoom::new(layout_box.geometry.effective_zoom);
        for tracks in [&mut grid.rows, &mut grid.columns] {
            for size in &mut tracks.used_track_sizes {
                *size = unzoom.scalar(*size);
            }
        }
        Some(grid)
    }

    /// Resolve both relative coordinate pairs from the target's layout.
    pub fn event_relative_position(
        &self,
        source: N,
        ancestors: &[N],
        viewport_point: LayoutPoint,
        page_point: LayoutPoint,
    ) -> EventRelativePosition {
        let view = self.source_view(source);
        let output = view.tree.source_output(source);
        let offset = output
            .as_ref()
            .and_then(|output| {
                let to_local = view.viewport_space()?.local_to_viewport.inverse()?;
                view.tree
                    .local_event_offset(output, to_local.map_point(viewport_point))
            })
            .unwrap_or(page_point);
        let layer_box = output.as_ref().and_then(|output| {
            output.principal_box.or_else(|| {
                output
                    .object_geometry
                    .first()
                    .map(|&index| view.tree.object_geometry[index].owner)
            })
        });
        let layer_origin = if let Some(start) = layer_box {
            Self::event_layer_origin(&view, start)
        } else {
            // Only a target without a layout object falls back to DOM ancestry.
            ancestors
                .iter()
                .find_map(|&ancestor| {
                    let view = self.source_view(ancestor);
                    let (_, layout_box) = view.principal_box()?;
                    Some(Self::event_layer_origin(&view, layout_box.id))
                })
                .flatten()
        };
        let layer = layer_origin.map_or(page_point, |origin| {
            LayoutPoint::new(
                page_point.x - self.viewport_scroll.x - origin.x,
                page_point.y - self.viewport_scroll.y - origin.y,
            )
        });
        EventRelativePosition { offset, layer }
    }

    fn event_layer_origin(
        view: &LayoutSourceView<'_, N>,
        start: LayoutOutputBoxId,
    ) -> Option<LayoutPoint> {
        view.ancestor_origins(Some(start))
            .find_map(|(tree, start)| {
                let layer = std::iter::successors(tree.boxes.get(start.index()), |layout_box| {
                    tree.boxes.get(layout_box.structural_parent?.index())
                })
                .find(|layout_box| layout_box.is_event_layer)?;
                let local_to_viewport = tree
                    .coordinate_space(layer.geometry.coordinate_space)?
                    .local_to_viewport;
                let viewport_to_document = view.viewport_space_for_tree(tree)?.local_to_viewport;
                Some(viewport_to_document.map_point(local_to_viewport.map_point(LayoutPoint::ZERO)))
            })
    }

    // Offset coordinates use the target's padding edge, or the shared IFC
    // coordinate space for a flattened inline layout object.
    fn local_event_offset(
        &self,
        output: &LayoutNodeOutput,
        viewport_point: LayoutPoint,
    ) -> Option<LayoutPoint> {
        let box_id = output.principal_box?;
        if let Some(inline_fragment) = output.fragments.iter().find_map(|id| {
            let fragment = self.fragment(*id)?;
            matches!(
                fragment.kind,
                LayoutFragmentKind::InlineBox {
                    box_id: fragment_box,
                    ..
                } if fragment_box == box_id
            )
            .then_some(fragment)
        }) {
            let inverse = self
                .coordinate_space(inline_fragment.coordinate_space)?
                .local_to_viewport
                .inverse()?;
            return Some(inverse.map_point(viewport_point));
        }

        let geometry = self.box_geometry(box_id)?;
        let inverse = self
            .coordinate_space(geometry.coordinate_space)?
            .local_to_viewport
            .inverse()?;
        let mut local = inverse.map_point(viewport_point);
        local.x -= geometry.padding_box.x - geometry.border_box.x;
        local.y -= geometry.padding_box.y - geometry.border_box.y;
        Some(local)
    }

    pub fn box_model_for_source(&self, source: N) -> Option<LayoutBoxModel> {
        let view = self.source_view(source);
        let (tree, output) = view.output()?;
        let mut model = tree.box_model_for_output(&output)?;
        if !view.embeddings.is_empty() {
            let transform = view.viewport_space()?.local_to_viewport;
            model.content = transform.map_quad(model.content);
            model.padding = transform.map_quad(model.padding);
            model.border = transform.map_quad(model.border);
            model.margin = transform.map_quad(model.margin);
        }
        Some(model)
    }

    pub(super) fn box_model_for_output(&self, output: &LayoutNodeOutput) -> Option<LayoutBoxModel> {
        let fragment_models =
            if let Some(principal) = self.split_inline_principal_with_promoted_blocks(output) {
                let mut models = Vec::new();
                self.visit_split_inline_cssom_fragments(principal, &output.fragments, |item| {
                    match item {
                        SplitInlineCssomItem::Inline(fragment)
                        | SplitInlineCssomItem::FallbackBox(fragment) => {
                            if let Some(model) = self.fragment_box_model(fragment) {
                                models.push((fragment.coordinate_space, model));
                            }
                        }
                        SplitInlineCssomItem::Wrapper(wrapper) => {
                            let rect = wrapper.scrolled_local;
                            models.push((
                                wrapper.coordinate_space,
                                LayoutFragmentBoxModel {
                                    content: rect,
                                    padding: rect,
                                    border: rect,
                                    margin: rect,
                                },
                            ));
                        }
                    }
                });
                if models
                    .iter()
                    .any(|(_, model)| model.border.width > 0.0 || model.border.height > 0.0)
                {
                    models
                        .retain(|(_, model)| model.border.width > 0.0 || model.border.height > 0.0);
                }
                models
            } else {
                output
                    .fragments
                    .iter()
                    .filter_map(|id| self.fragment(*id))
                    .filter_map(|fragment| {
                        self.fragment_box_model(fragment)
                            .map(|model| (fragment.coordinate_space, model))
                    })
                    .collect::<Vec<_>>()
            };
        if !fragment_models.is_empty() {
            return self.project_fragment_box_models(&fragment_models);
        }

        let box_id = output.principal_box?;
        let geometry = self.box_geometry(box_id)?;
        self.project_local_box_model(geometry.coordinate_space, geometry.into())
    }

    pub fn client_rects_for_source(&self, source: N) -> Vec<LayoutQuad> {
        self.source_quads(source, Self::client_rects_for_output)
    }

    fn source_quads(
        &self,
        source: N,
        project: impl FnOnce(&Self, &LayoutNodeOutput) -> Vec<LayoutQuad>,
    ) -> Vec<LayoutQuad> {
        let view = self.source_view(source);
        let Some((tree, output)) = view.output() else {
            return Vec::new();
        };
        let Some(space) = view.viewport_space() else {
            return Vec::new();
        };
        let mut quads = project(tree, &output);
        if space.local_to_viewport != LayoutTransform2D::IDENTITY {
            for quad in &mut quads {
                *quad = space.local_to_viewport.map_quad(*quad);
            }
        }
        quads
    }

    pub(super) fn client_rects_for_output(&self, output: &LayoutNodeOutput) -> Vec<LayoutQuad> {
        if let Some(principal) = self.split_inline_principal_with_promoted_blocks(output) {
            let mut quads = Vec::new();
            self.visit_split_inline_cssom_fragments(
                principal,
                &output.fragments,
                |item| match item {
                    SplitInlineCssomItem::Inline(fragment)
                    | SplitInlineCssomItem::FallbackBox(fragment) => {
                        if let Some(space) = self.coordinate_space(fragment.coordinate_space) {
                            quads.push(space.local_to_viewport.map_rect(fragment.rect));
                        }
                    }
                    SplitInlineCssomItem::Wrapper(wrapper) => {
                        if let Some(space) = self.coordinate_space(wrapper.coordinate_space) {
                            quads.push(space.local_to_viewport.map_rect(wrapper.scrolled_local));
                        }
                    }
                },
            );
            quads.extend(self.object_quads_for_output(output));
            return quads;
        }
        output
            .fragments
            .iter()
            .filter_map(|id| self.fragment(*id))
            .filter(|fragment| {
                matches!(
                    fragment.kind,
                    LayoutFragmentKind::Box { .. } | LayoutFragmentKind::InlineBox { .. }
                )
            })
            .filter_map(|fragment| {
                self.coordinate_space(fragment.coordinate_space)
                    .map(|space| space.local_to_viewport.map_rect(fragment.rect))
            })
            .chain(self.object_quads_for_output(output))
            .collect()
    }

    fn object_quads_for_output<'a>(
        &'a self,
        output: &'a LayoutNodeOutput,
    ) -> impl Iterator<Item = LayoutQuad> + 'a {
        output.object_geometry.iter().filter_map(|index| {
            let object = self.object_geometry.get(*index)?;
            let geometry = self.box_geometry(object.owner)?;
            let space = self.coordinate_space(geometry.coordinate_space)?;
            Some(LayoutQuad {
                points: object
                    .quad
                    .points
                    .map(|point| space.local_to_viewport.map_point(point)),
            })
        })
    }

    pub fn content_quads_for_source(&self, source: N) -> Vec<LayoutQuad> {
        self.source_quads(source, Self::content_quads_for_output)
    }

    pub(super) fn content_quads_for_output(&self, output: &LayoutNodeOutput) -> Vec<LayoutQuad> {
        let has_promoted_block = self
            .split_inline_principal_with_promoted_blocks(output)
            .is_some();
        output
            .fragments
            .iter()
            .filter_map(|id| self.fragment(*id))
            .filter(|fragment| {
                matches!(
                    fragment.kind,
                    LayoutFragmentKind::Box { .. }
                        | LayoutFragmentKind::InlineBox { .. }
                        | LayoutFragmentKind::Text { .. }
                )
            })
            .filter_map(|fragment| {
                // Chromium's content quads are border-box quads.
                let rect = self
                    .fragment_box_model(fragment)
                    .map_or(fragment.rect, |model| model.border);
                // Split inlines carry empty leading/trailing edge inline
                // continuations around promoted block children. Omit those
                // zero-area border-box edge fragments from CDP content quads so
                // hit/quad consumers see only the real inline (including
                // padded/bordered edges) and block quads.
                if has_promoted_block
                    && matches!(fragment.kind, LayoutFragmentKind::InlineBox { .. })
                    && !(rect.width > 0.0 && rect.height > 0.0)
                {
                    return None;
                }
                self.coordinate_space(fragment.coordinate_space)
                    .map(|space| space.local_to_viewport.map_rect(rect))
            })
            .chain(self.object_quads_for_output(output))
            .collect()
    }

    pub fn text_range_rects(&self, source: N, utf16_range: Range<usize>) -> Vec<LayoutQuad> {
        self.source_quads(source, |tree, output| {
            tree.text_range_rects_for_output(output, utf16_range)
        })
    }

    pub(super) fn text_range_rects_for_output(
        &self,
        output: &LayoutNodeOutput,
        utf16_range: Range<usize>,
    ) -> Vec<LayoutQuad> {
        #[derive(Clone, Copy)]
        struct SelectedTextRect {
            box_id: LayoutOutputBoxId,
            line_index: usize,
            rtl: bool,
            vertical: bool,
            coordinate_space: LayoutCoordinateSpaceId,
            rect: LayoutRect,
        }

        let mut selected = output
            .fragments
            .iter()
            .filter_map(|id| self.fragment(*id))
            .filter_map(|fragment| {
                let LayoutFragmentKind::Text {
                    box_id,
                    line_index,
                    source_utf16_range,
                    rtl,
                    vertical,
                    ..
                } = &fragment.kind
                else {
                    return None;
                };
                let source_len = source_utf16_range
                    .end
                    .saturating_sub(source_utf16_range.start);
                let (selected_start, selected_end) = if utf16_range.is_empty() {
                    if utf16_range.start < source_utf16_range.start
                        || utf16_range.start > source_utf16_range.end
                    {
                        return None;
                    }
                    let point = utf16_range
                        .start
                        .saturating_sub(source_utf16_range.start)
                        .min(source_len);
                    (point, point)
                } else {
                    let start = source_utf16_range.start.max(utf16_range.start);
                    let end = source_utf16_range.end.min(utf16_range.end);
                    if start >= end {
                        return None;
                    }
                    (
                        start.saturating_sub(source_utf16_range.start),
                        end.saturating_sub(source_utf16_range.start),
                    )
                };
                let denominator = source_len.max(1) as f32;
                let start_ratio = selected_start as f32 / denominator;
                let end_ratio = selected_end as f32 / denominator;
                let visual_start_ratio = if *rtl { 1.0 - end_ratio } else { start_ratio };
                // Slice and coalesce in inline order, then map the resulting
                // interval back to physical coordinates before CSS transforms.
                let rect = fragment.rect.inline_axes(*vertical);
                let rect = LayoutRect::new(
                    rect.x + rect.width * visual_start_ratio,
                    rect.y,
                    rect.width * (end_ratio - start_ratio),
                    rect.height,
                );
                Some(SelectedTextRect {
                    box_id: *box_id,
                    line_index: *line_index,
                    rtl: *rtl,
                    vertical: *vertical,
                    coordinate_space: fragment.coordinate_space,
                    rect,
                })
            })
            .collect::<Vec<_>>();

        // Parley exposes cluster-level source fragments, while CSSOM View
        // exposes one Range rect per contiguous directional run on a line.
        // Keep opposite bidi runs separate, but merge adjacent clusters from
        // the same source box before mapping through transforms.
        selected.sort_by(|left, right| {
            left.coordinate_space
                .index()
                .cmp(&right.coordinate_space.index())
                .then_with(|| left.box_id.index().cmp(&right.box_id.index()))
                .then_with(|| left.line_index.cmp(&right.line_index))
                .then_with(|| left.rtl.cmp(&right.rtl))
                .then_with(|| left.rect.y.total_cmp(&right.rect.y))
                .then_with(|| left.rect.x.total_cmp(&right.rect.x))
        });
        let mut merged: Vec<SelectedTextRect> = Vec::with_capacity(selected.len());
        for fragment in selected {
            let can_merge = merged.last().is_some_and(|previous| {
                let tolerance = previous
                    .rect
                    .width
                    .abs()
                    .max(fragment.rect.width.abs())
                    .max(1.0)
                    * f32::EPSILON
                    * 16.0;
                previous.box_id == fragment.box_id
                    && previous.line_index == fragment.line_index
                    && previous.rtl == fragment.rtl
                    && previous.coordinate_space == fragment.coordinate_space
                    && (previous.rect.y - fragment.rect.y).abs() <= tolerance
                    && (previous.rect.height - fragment.rect.height).abs() <= tolerance
                    && fragment.rect.x <= previous.rect.right() + tolerance
            });
            if can_merge {
                let previous = merged.last_mut().expect("checked above");
                previous.rect = previous.rect.union(fragment.rect);
            } else {
                merged.push(fragment);
            }
        }

        // Line indices already preserve column order, including vertical-rl.
        let vertical = merged.first().is_some_and(|fragment| fragment.vertical);
        let mut quads = merged
            .into_iter()
            .filter_map(|fragment| {
                let rect = fragment.rect.inline_axes(fragment.vertical);
                self.coordinate_space(fragment.coordinate_space)
                    .map(|space| space.local_to_viewport.map_rect(rect))
            })
            .collect::<Vec<_>>();
        if vertical {
            return quads;
        }
        quads.sort_by(|left, right| {
            let left = left.bounding_rect();
            let right = right.bounding_rect();
            left.y
                .total_cmp(&right.y)
                .then_with(|| left.x.total_cmp(&right.x))
        });
        quads
    }
}

impl<N> FrozenLayoutBox<N> {
    fn resize_observer_metrics(
        &self,
        device_pixel_ratio: f64,
    ) -> Option<LayoutResizeObserverMetrics> {
        let sizing = self.css_sizing?;
        let unzoom = CssomAbsoluteZoom::new(self.effective_zoom);
        let content_size = unzoom.size(LayoutSize::new(
            self.content_box.width,
            self.content_box.height,
        ));
        let border_size = unzoom.size(LayoutSize::new(
            self.border_box.width,
            self.border_box.height,
        ));
        let content_rect = LayoutRect::new(
            unzoom.scalar(self.content_box.x - self.padding_box.x),
            unzoom.scalar(self.content_box.y - self.padding_box.y),
            content_size.width,
            content_size.height,
        );
        let logical = |size: LayoutSize| {
            let (inline_size, block_size) = if sizing.horizontal {
                (size.width, size.height)
            } else {
                (size.height, size.width)
            };
            LayoutResizeObserverSize {
                inline_size,
                block_size,
            }
        };
        let device_width = snapped_device_pixel_extent(
            self.layout_origin_in_document.x,
            self.content_box.width,
            device_pixel_ratio,
        );
        let device_height = snapped_device_pixel_extent(
            self.layout_origin_in_document.y,
            self.content_box.height,
            device_pixel_ratio,
        );
        Some(LayoutResizeObserverMetrics {
            content_rect,
            content_box_size: logical(content_size),
            border_box_size: logical(border_size),
            device_pixel_content_box_size: if sizing.horizontal {
                (device_width, device_height)
            } else {
                (device_height, device_width)
            },
        })
    }

    fn used_size(&self) -> Option<LayoutUsedSize> {
        let sizing = self.css_sizing?;
        let rect = match sizing.box_kind {
            CssSizingBox::Content => self.content_box,
            CssSizingBox::Border => self.border_box,
        };
        let size = CssomAbsoluteZoom::new(self.effective_zoom)
            .size(LayoutSize::new(rect.width, rect.height));
        let (inline_size, block_size) = if sizing.horizontal {
            (size.width, size.height)
        } else {
            (size.height, size.width)
        };
        Some(LayoutUsedSize {
            width: size.width,
            height: size.height,
            inline_size,
            block_size,
        })
    }
}

fn snapped_device_pixel_extent(origin: f32, size: f32, device_pixel_ratio: f64) -> f64 {
    // The untransformed layout origin and size already include CSS zoom. Both
    // edges snap to the same device-pixel grid, including at negative offsets.
    let start = (f64::from(origin) * device_pixel_ratio).fract();
    let end = start + f64::from(size) * device_pixel_ratio;
    (end + 0.5).floor() - (start + 0.5).floor()
}

/// Converts effective-zoomed layout scalars to the coordinate space exposed
/// by CSSOM box sizes and scroll metrics. Viewport quads intentionally stay
/// zoomed: their normalized bases map points back into these unzoomed sizes.
#[derive(Clone, Copy)]
struct CssomAbsoluteZoom(f32);

impl CssomAbsoluteZoom {
    fn new(effective_zoom: f32) -> Self {
        debug_assert!(effective_zoom.is_finite() && effective_zoom > 0.0);
        Self(if effective_zoom.is_finite() && effective_zoom > 0.0 {
            effective_zoom
        } else {
            1.0
        })
    }

    fn point(self, point: LayoutPoint) -> LayoutPoint {
        LayoutPoint::new(point.x / self.0, point.y / self.0)
    }

    fn scalar(self, value: f32) -> f32 {
        value / self.0
    }

    fn size(self, size: LayoutSize) -> LayoutSize {
        LayoutSize::new(size.width / self.0, size.height / self.0)
    }
}

fn offset_border_box_size(
    geometry: &LayoutBoxGeometry,
    inline: Option<InlineOffsetGeometry>,
) -> LayoutSize {
    inline.map_or_else(
        || LayoutSize::new(geometry.border_box.width, geometry.border_box.height),
        |geometry| geometry.size,
    )
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn is_promoted_split_inline_block(
        &self,
        principal: LayoutOutputBoxId,
        box_id: LayoutOutputBoxId,
    ) -> bool {
        if box_id == principal {
            return false;
        }
        let Some(principal_box) = self.boxes.get(principal.index()) else {
            return false;
        };
        let Some(child_box) = self.boxes.get(box_id.index()) else {
            return false;
        };
        principal_box.display.is_inline_flow()
            && principal_box.principal_source.is_some()
            && child_box.geometry_source != principal_box.principal_source
    }

    fn is_owned_inline_fragment_box(
        &self,
        principal: LayoutOutputBoxId,
        fragment_box: LayoutOutputBoxId,
    ) -> bool {
        if fragment_box == principal {
            return true;
        }
        let Some(principal_box) = self.boxes.get(principal.index()) else {
            return false;
        };
        let Some(source) = principal_box.principal_source else {
            return false;
        };
        principal_box.display.is_inline_flow()
            && self
                .boxes
                .get(fragment_box.index())
                .is_some_and(|layout_box| layout_box.geometry_source == Some(source))
    }

    fn split_inline_principal_with_promoted_blocks(
        &self,
        output: &LayoutNodeOutput,
    ) -> Option<LayoutOutputBoxId> {
        let principal = output.principal_box?;
        let principal_box = self.boxes.get(principal.index())?;
        if !principal_box.display.is_inline_flow() || principal_box.principal_source.is_none() {
            return None;
        }
        output
            .fragments
            .iter()
            .any(|id| {
                self.fragment(*id).is_some_and(|fragment| {
                    matches!(
                        fragment.kind,
                        LayoutFragmentKind::Box { box_id }
                            if self.is_promoted_split_inline_block(principal, box_id)
                    )
                })
            })
            .then_some(principal)
    }

    fn promoted_block_rect_in_containing_block(
        &self,
        block_id: LayoutOutputBoxId,
    ) -> Option<(LayoutOutputBoxId, LayoutRect)> {
        let block = self.boxes.get(block_id.index())?;
        let cb = block.geometry.parent?;
        let cb_box = self.boxes.get(cb.index())?;
        let origin_in_cb = self
            .split_inline_flow_origins
            .get(&block_id)
            .copied()
            .unwrap_or_else(|| {
                let cb_origin = cb_box.geometry.layout_origin_in_document;
                LayoutPoint::new(
                    block.geometry.layout_origin_in_document.x - cb_origin.x,
                    block.geometry.layout_origin_in_document.y - cb_origin.y,
                )
            });
        let local = LayoutRect::new(
            origin_in_cb.x + block.geometry.border_box.x,
            origin_in_cb.y + block.geometry.border_box.y,
            block.geometry.border_box.width,
            block.geometry.border_box.height,
        );
        Some((cb, local))
    }

    fn finish_split_inline_block_wrapper(
        &self,
        cb: LayoutOutputBoxId,
        run_bounds: LayoutRect,
    ) -> Option<SplitInlineBlockWrapper> {
        let cb_box = self.boxes.get(cb.index())?;
        let cb_space = self.coordinate_space(cb_box.geometry.coordinate_space)?;
        let horizontal = std::iter::successors(Some(cb), |id| self.boxes.get(id.index())?.parent)
            .find_map(|id| {
                self.boxes
                    .get(id.index())?
                    .css_sizing
                    .map(|sizing| sizing.horizontal)
            })
            .unwrap_or(true);
        let wrapper_local = if horizontal {
            LayoutRect::new(
                cb_box.geometry.content_box.x,
                run_bounds.y,
                cb_box.geometry.content_box.width,
                run_bounds.height,
            )
        } else {
            LayoutRect::new(
                run_bounds.x,
                cb_box.geometry.content_box.y,
                run_bounds.width,
                cb_box.geometry.content_box.height,
            )
        };
        let cb_scroll = if cb != self.root_box && cb_box.scroll_extent.is_scroll_container {
            cb_box.scroll_extent.applied_offset
        } else {
            LayoutPoint::ZERO
        };
        let scrolled_local = LayoutRect::new(
            wrapper_local.x - cb_scroll.x,
            wrapper_local.y - cb_scroll.y,
            wrapper_local.width,
            wrapper_local.height,
        );
        let cb_origin = cb_box.geometry.layout_origin_in_document;
        let document_border = LayoutRect::new(
            cb_origin.x + wrapper_local.x,
            cb_origin.y + wrapper_local.y,
            wrapper_local.width,
            wrapper_local.height,
        );
        let viewport_origin_ignoring_transforms = cb_space
            .local_to_viewport_ignoring_css_transforms
            .map_point(LayoutPoint::new(scrolled_local.x, scrolled_local.y));
        Some(SplitInlineBlockWrapper {
            coordinate_space: cb_box.geometry.coordinate_space,
            scrolled_local,
            document_border,
            viewport_origin_ignoring_transforms,
        })
    }

    fn visit_split_inline_cssom_fragments<'a>(
        &'a self,
        principal: LayoutOutputBoxId,
        fragments: &[LayoutFragmentId],
        mut visit: impl FnMut(SplitInlineCssomItem<'a>),
    ) {
        let mut pending: Option<(LayoutOutputBoxId, LayoutRect)> = None;
        let flush = |pending: &mut Option<(LayoutOutputBoxId, LayoutRect)>,
                     visit: &mut dyn FnMut(SplitInlineCssomItem<'a>)| {
            if let Some((cb, bounds)) = pending.take()
                && let Some(wrapper) = self.finish_split_inline_block_wrapper(cb, bounds)
            {
                visit(SplitInlineCssomItem::Wrapper(wrapper));
            }
        };

        for id in fragments {
            let Some(fragment) = self.fragment(*id) else {
                continue;
            };
            match fragment.kind {
                LayoutFragmentKind::Box { box_id }
                    if self.is_promoted_split_inline_block(principal, box_id) =>
                {
                    if let Some((cb, local_rect)) =
                        self.promoted_block_rect_in_containing_block(box_id)
                    {
                        if let Some((pending_cb, bounds)) = &mut pending {
                            if *pending_cb == cb {
                                *bounds = bounds.union(local_rect);
                                continue;
                            }
                            flush(&mut pending, &mut visit);
                        }
                        pending = Some((cb, local_rect));
                    } else {
                        flush(&mut pending, &mut visit);
                        visit(SplitInlineCssomItem::FallbackBox(fragment));
                    }
                }
                LayoutFragmentKind::InlineBox { .. } => {
                    flush(&mut pending, &mut visit);
                    visit(SplitInlineCssomItem::Inline(fragment));
                }
                LayoutFragmentKind::Box { .. } => {
                    flush(&mut pending, &mut visit);
                    visit(SplitInlineCssomItem::FallbackBox(fragment));
                }
                LayoutFragmentKind::Text { .. } | LayoutFragmentKind::Line { .. } => {}
            }
        }
        flush(&mut pending, &mut visit);
    }

    /// Returns the untransformed CSSOM offset geometry for a flattened inline.
    ///
    /// CSSOM View defines `offsetLeft`/`offsetTop` from the first fragment and
    /// `offsetWidth`/`offsetHeight` from the bounding box of all non-empty
    /// border-box fragments. Mapping each fragment through its IFC owner's
    /// document-layout origin keeps that geometry in one physical coordinate
    /// system while intentionally excluding transforms and scrolling.
    fn inline_offset_geometry(
        &self,
        box_id: LayoutOutputBoxId,
        fragments: &[LayoutFragmentId],
    ) -> Option<InlineOffsetGeometry> {
        let mut first_fragment = None;
        let mut bounds = None::<LayoutRect>;
        let mut record_border = |document_border: LayoutRect, viewport_origin: LayoutPoint| {
            first_fragment.get_or_insert((
                LayoutPoint::new(document_border.x, document_border.y),
                viewport_origin,
            ));

            // Blink's BoundingBoxRelativeToFirstFragment uses UniteIfNonZero,
            // which discards only a 0-by-0 fragment. A one-dimensional
            // fragment still contributes its non-zero axis to offset geometry.
            if document_border.width == 0.0 && document_border.height == 0.0 {
                return;
            }
            bounds = Some(bounds.map_or(document_border, |current| current.union(document_border)));
        };

        self.visit_split_inline_cssom_fragments(box_id, fragments, |item| match item {
            SplitInlineCssomItem::Inline(fragment) => {
                let LayoutFragmentKind::InlineBox {
                    box_id: fragment_box,
                    ..
                } = fragment.kind
                else {
                    return;
                };
                if !self.is_owned_inline_fragment_box(box_id, fragment_box) {
                    return;
                }
                let Some(box_model) = self.fragment_box_model(fragment) else {
                    return;
                };
                let Some(fragment_space) = self.coordinate_space(fragment.coordinate_space) else {
                    return;
                };
                let Some(owner) = fragment_space.owner else {
                    return;
                };
                let Some(owner_geometry) = self.box_geometry(owner) else {
                    return;
                };
                let border = box_model.border;
                let owner_origin = owner_geometry.layout_origin_in_document;
                let local_origin = LayoutPoint::new(border.x, border.y);
                let document_border = LayoutRect::new(
                    owner_origin.x + border.x,
                    owner_origin.y + border.y,
                    border.width,
                    border.height,
                );
                let viewport_origin = fragment_space
                    .local_to_viewport_ignoring_css_transforms
                    .map_point(local_origin);
                record_border(document_border, viewport_origin);
            }
            SplitInlineCssomItem::Wrapper(wrapper) => {
                record_border(
                    wrapper.document_border,
                    wrapper.viewport_origin_ignoring_transforms,
                );
            }
            SplitInlineCssomItem::FallbackBox(fragment) => {
                let LayoutFragmentKind::Box { box_id: block_id } = fragment.kind else {
                    return;
                };
                if !self.is_promoted_split_inline_block(box_id, block_id) {
                    return;
                }
                let Some(geometry) = self.box_geometry(block_id) else {
                    return;
                };
                let Some(space) = self.coordinate_space(geometry.coordinate_space) else {
                    return;
                };
                let document_border = LayoutRect::new(
                    geometry.layout_origin_in_document.x + geometry.border_box.x,
                    geometry.layout_origin_in_document.y + geometry.border_box.y,
                    geometry.border_box.width,
                    geometry.border_box.height,
                );
                let viewport_origin =
                    space
                        .local_to_viewport_ignoring_css_transforms
                        .map_point(LayoutPoint::new(
                            geometry.border_box.x,
                            geometry.border_box.y,
                        ));
                record_border(document_border, viewport_origin);
            }
        });

        let (layout_origin_in_document, border_origin_in_viewport_ignoring_css_transforms) =
            first_fragment?;
        let size = bounds.map_or(LayoutSize::ZERO, |rect| {
            LayoutSize::new(rect.width, rect.height)
        });
        Some(InlineOffsetGeometry {
            layout_origin_in_document,
            border_origin_in_viewport_ignoring_css_transforms,
            size,
        })
    }

    fn project_fragment_box_models(
        &self,
        models: &[(LayoutCoordinateSpaceId, LayoutFragmentBoxModel)],
    ) -> Option<LayoutBoxModel> {
        let first_space = models.first()?.0;
        if models.iter().all(|(space, _)| *space == first_space) {
            let mut combined = models.first()?.1;
            for (_, model) in &models[1..] {
                combined.content = combined.content.union(model.content);
                combined.padding = combined.padding.union(model.padding);
                combined.border = combined.border.union(model.border);
                combined.margin = combined.margin.union(model.margin);
            }
            return self.project_local_box_model(first_space, combined);
        }

        let mut projected = models
            .iter()
            .filter_map(|(space, model)| self.project_local_box_model(*space, *model));
        let first = projected.next()?;
        let combined = projected.fold(first, |mut combined, model| {
            combined.content = axis_aligned_union(combined.content, model.content);
            combined.padding = axis_aligned_union(combined.padding, model.padding);
            combined.border = axis_aligned_union(combined.border, model.border);
            combined.margin = axis_aligned_union(combined.margin, model.margin);
            combined
        });
        Some(combined)
    }

    fn offset_parent_box(
        &self,
        box_id: LayoutOutputBoxId,
        offset_parent_is_exposed: &mut impl FnMut(N) -> bool,
    ) -> Option<LayoutOutputBoxId> {
        let geometry = self.box_geometry(box_id)?;
        if box_id == self.root_box || geometry.is_body_element || geometry.is_in_top_layer {
            return None;
        }
        let base_is_positioned = geometry.position != LayoutPosition::Static;
        let base_effective_zoom = geometry.effective_zoom;
        let mut in_fixed_position_chain = geometry.position == LayoutPosition::Fixed;
        let mut candidate = geometry.structural_parent;
        while let Some(id) = candidate {
            let parent = self.box_geometry(id)?;
            // A descendant can use the top-layer box itself as its offset
            // parent, but the search cannot cross back into the document.
            candidate = parent.structural_parent.filter(|_| !parent.is_in_top_layer);
            let source = self
                .boxes
                .get(id.index())
                .and_then(|layout_box| layout_box.geometry_source);
            let Some(source) = source else {
                continue;
            };

            if !offset_parent_is_exposed(source) {
                if parent.establishes_fixed_containing_block {
                    in_fixed_position_chain = false;
                } else if parent.position == LayoutPosition::Fixed {
                    in_fixed_position_chain = true;
                }
                continue;
            }

            if in_fixed_position_chain {
                if parent.establishes_fixed_containing_block {
                    return Some(id);
                }
            } else if parent.establishes_positioned_containing_block
                || parent.is_body_element
                || (!base_is_positioned && parent.is_table_offset_parent)
            {
                return Some(id);
            }
            // CSSOM View preserves WebKit/Blink's long-standing extension:
            // offsetParent stops at the first exposed layout ancestor whose
            // absolute zoom differs from the target. Resolve ordinary
            // containing-block candidates first, exactly as Blink does, then
            // admit this geometry-coordinate boundary.
            if base_effective_zoom != parent.effective_zoom {
                return Some(id);
            }
            in_fixed_position_chain |= parent.position == LayoutPosition::Fixed;
        }
        None
    }

    fn project_local_box_model(
        &self,
        coordinate_space: LayoutCoordinateSpaceId,
        model: LayoutFragmentBoxModel,
    ) -> Option<LayoutBoxModel> {
        let transform = self.coordinate_space(coordinate_space)?.local_to_viewport;
        Some(LayoutBoxModel {
            content: transform.map_rect(model.content),
            padding: transform.map_rect(model.padding),
            border: transform.map_rect(model.border),
            margin: transform.map_rect(model.margin),
        })
    }
}

fn axis_aligned_union(left: LayoutQuad, right: LayoutQuad) -> LayoutQuad {
    LayoutTransform2D::IDENTITY.map_rect(left.bounding_rect().union(right.bounding_rect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_tree::{
        FrozenCoordinateSpace, FrozenLayoutBox, LayoutFragment, LayoutScrollExtent, LayoutViewport,
    };

    fn identity_space(owner: Option<LayoutOutputBoxId>) -> FrozenCoordinateSpace {
        FrozenCoordinateSpace {
            owner,
            local_to_viewport: LayoutTransform2D::IDENTITY,
            local_to_viewport_ignoring_css_transforms: LayoutTransform2D::IDENTITY,
        }
    }

    fn inline_fragment_tree() -> FrozenLayoutTree<u8> {
        let box_id = LayoutOutputBoxId::from_index(0);
        let coordinate_space = LayoutCoordinateSpaceId::from_index(1);
        let skipped_fragment = LayoutFragmentId::from_index(0);
        let valid_fragment = LayoutFragmentId::from_index(1);
        let fragment = |id, inline_box_model| LayoutFragment {
            id,
            kind: LayoutFragmentKind::InlineBox {
                box_id,
                line_index: 0,
                has_start_edge: true,
                has_end_edge: true,
            },
            rect: LayoutRect::ZERO,
            inline_box_model,
            coordinate_space,
            clip_chain: None,
            paint_order: None,
        };
        let valid_box_model = LayoutFragmentBoxModel {
            content: LayoutRect::new(3.0, 4.0, 0.0, 5.0),
            padding: LayoutRect::new(3.0, 4.0, 0.0, 5.0),
            border: LayoutRect::new(3.0, 4.0, 0.0, 5.0),
            margin: LayoutRect::new(3.0, 4.0, 0.0, 5.0),
        };
        let scroll_extent = LayoutScrollExtent {
            scrollport: LayoutRect::ZERO,
            scrollable_overflow: LayoutRect::ZERO,
            scroll_size: LayoutSize::ZERO,
            applied_offset: LayoutPoint::ZERO,
            minimum_offset: LayoutPoint::ZERO,
            maximum_offset: LayoutPoint::ZERO,
            is_scroll_container: false,
            allows_user_scroll_x: false,
            allows_user_scroll_y: false,
            allows_scroll_chaining: [true; 2],
            clips_overflow: false,
            scrollbar_controls: None,
        };
        FrozenLayoutTree::new(
            0_u8,
            LayoutViewport::new(100, 100, 1.0),
            LayoutPoint::ZERO,
            LayoutSize::new(100.0, 100.0),
            box_id,
            vec![FrozenLayoutBox {
                display: crate::LayoutDisplay::Block,
                list_marker_position: crate::LayoutListMarkerPosition::Outside,
                geometry: LayoutBoxGeometry {
                    id: box_id,
                    effective_zoom: 1.0,
                    structural_parent: None,
                    parent: None,
                    layout_parent: None,
                    position: LayoutPosition::Static,
                    coordinate_space,
                    clip_chain: None,
                    content_box: LayoutRect::ZERO,
                    padding_box: LayoutRect::ZERO,
                    border_box: LayoutRect::ZERO,
                    margin_box: LayoutRect::ZERO,
                    fragments: vec![skipped_fragment, valid_fragment],
                    layout_origin_in_document: LayoutPoint::new(100.0, 200.0),
                    is_body_element: false,
                    is_in_top_layer: false,
                    is_table_offset_parent: false,
                    establishes_positioned_containing_block: false,
                    establishes_fixed_containing_block: false,
                    visible: true,
                    pointer_events: true,
                },
                scroll_extent,
                coordinate_space: identity_space(Some(box_id)),
                geometry_source: Some(1),
                principal_source: Some(1),
                hit_source: Some(1),
                pseudo: None,
                css_sizing: None,
                positioned_insets: None,
                is_event_layer: false,
                svg_layout: None,
                resolved_grid_tracks: None,
            }],
            vec![
                fragment(skipped_fragment, None),
                fragment(valid_fragment, std::num::NonZeroU32::new(1)),
            ],
            vec![valid_box_model],
            Vec::new(),
            identity_space(None),
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn owner_bounds_follow_fragment_edits_and_current_transforms() {
        let mut cold = inline_fragment_tree();
        for (i, fragment) in cold.fragments.dense.iter_mut().enumerate() {
            fragment.rect = LayoutRect::new(1.0, i as f32 * 15.0, 10.0, 10.0);
            fragment.paint_order = std::num::NonZeroU64::new(i as u64 + 1);
        }
        let mut retained = inline_fragment_tree();
        retained.fragments = cold.fragments.clone();
        retained.fragments.separate_owners();
        for transform in [
            LayoutTransform2D::IDENTITY,
            LayoutTransform2D::translation(7.0, 4.0)
                .concatenate(LayoutTransform2D::scale(2.0, 1.5)),
            LayoutTransform2D::scale(0.0, 1.0),
        ] {
            cold.boxes[0].coordinate_space.local_to_viewport = transform;
            retained.boxes[0].coordinate_space.local_to_viewport = transform;
            for y in 0..60 {
                for x in 0..48 {
                    let p = LayoutPoint::new(x as f32, y as f32);
                    assert_eq!(cold.hit_test(p, false), retained.hit_test(p, false));
                    assert_eq!(cold.hit_test_all(p, true), retained.hit_test_all(p, true));
                }
            }
            let fragment = &mut cold.fragments.dense[1];
            fragment.rect = LayoutRect::new(10.0, 24.0, 9.0, 12.0);
            retained
                .fragments
                .set_rects(&[(fragment.id, fragment.rect)]);
        }
    }

    fn measure_svg_viewports(tree: &mut FrozenLayoutTree<u8>, roots: &[u8]) {
        let mut svg = Box::new(crate::layout_tree::PublishedSvgLayouts::new());
        for (index, &source) in roots.iter().enumerate() {
            let owner = LayoutOutputBoxId::from_index(index);
            if index != 0 {
                let mut layout_box = tree.boxes[0].clone();
                layout_box.geometry.id = owner;
                layout_box.geometry.fragments.clear();
                layout_box.coordinate_space.owner = Some(owner);
                tree.boxes.push(layout_box);
            }
            svg.measure(
                source,
                crate::pass::InlineSvgViewport {
                    owner,
                    size: crate::LayoutSize::new(100.0, 100.0),
                    clips_overflow: false,
                    geometry_projected: false,
                },
            )
            .unwrap();
        }
        tree.install_svg_layouts(Some(svg));
    }

    fn svg_layout_with_embedded_css(source: u8) -> std::sync::Arc<crate::SvgLayoutResult<u8>> {
        let html = source + 2;
        let mut embedded = Box::new(inline_fragment_tree());
        embedded.boxes[0].geometry_source = Some(html);
        embedded.boxes[0].principal_source = Some(html);
        embedded.boxes[0].hit_source = Some(html);
        std::sync::Arc::new(crate::SvgLayoutResult {
            elements: vec![source, source + 1, html],
            embedded: vec![crate::InlineSvgEmbeddedLayout::new(1, 2..3, embedded)],
            hit_targets: Box::default(),
            dom_metrics: Box::new([(
                1,
                crate::SvgDomMetrics {
                    local_transform: Some(LayoutTransform2D::IDENTITY),
                    ..Default::default()
                },
            )]),
            reference_dependencies: Vec::new(),
            reused_node_count: 0,
            scene: crate::svg::SvgSceneInput {
                transform: LayoutTransform2D::IDENTITY,
                clips_overflow: false,
                root_mask: None,
                children: Vec::new(),
            },
        })
    }

    #[test]
    fn svg_projection_preserves_the_published_layout_and_embedded_box_owner() {
        let mut tree = inline_fragment_tree();
        measure_svg_viewports(&mut tree, &[10]);
        let layout = svg_layout_with_embedded_css(10);
        tree.published_svg_layouts
            .as_mut()
            .unwrap()
            .insert(tree.boxes[0].svg_layout.unwrap(), layout.clone());
        let quad = LayoutTransform2D::IDENTITY.map_rect(LayoutRect::new(1.0, 2.0, 10.0, 20.0));

        let mut page_metrics = tree.retention_metrics();
        page_metrics.estimated_geometry_bytes = crate::MAX_RETAINED_LAYOUT_TREE_BYTES;
        let original = page_metrics;
        let projection = || {
            vec![crate::SvgLayoutUpdate {
                root: 10,
                objects: vec![(11, quad)],
                result: None,
            }]
        };
        assert!(matches!(
            tree.append_inline_svg_geometry_with_metrics(0, projection(), &mut page_metrics),
            Err(crate::LayoutError::TreeRetentionBudgetExceeded { .. })
        ));
        assert_eq!(page_metrics, original);
        assert!(tree.pending_published_svg_layout(11).is_some());
        assert!(tree.object_geometry.is_empty());

        tree.append_inline_svg_geometry(0, projection()).unwrap();
        assert!(tree.pending_published_svg_layout(11).is_none());
        assert!(std::sync::Arc::ptr_eq(
            tree.svg_layout_result(10).unwrap(),
            &layout
        ));
        assert!(tree.principal_box_for_source(12).is_some());
        assert!(tree.svg_dom_metrics(11).unwrap().local_transform.is_some());
        assert_eq!(tree.client_rects_for_source(11), vec![quad]);
        assert_eq!(
            tree.offset_size_for_source(12),
            Some(LayoutSize::new(0.0, 5.0))
        );
        assert_eq!(tree.offset_size_for_source(11), None);
    }

    #[test]
    fn svg_layout_budget_rejects_a_new_result_without_publishing_its_quads() {
        let mut tree = inline_fragment_tree();
        measure_svg_viewports(&mut tree, &[10, 20]);
        let first = tree.boxes[0].svg_layout.unwrap();
        let second = tree.boxes[1].svg_layout.unwrap();
        assert_ne!(first, second);
        let quad = LayoutTransform2D::IDENTITY.map_rect(LayoutRect::new(1.0, 2.0, 10.0, 20.0));
        let update = |root| {
            vec![crate::SvgLayoutUpdate {
                root,
                objects: vec![(root + 1, quad)],
                result: Some(svg_layout_with_embedded_css(root)),
            }]
        };
        tree.append_inline_svg_geometry(0, update(10)).unwrap();
        let local = tree.retention_metrics();
        assert!(matches!(
            tree.append_inline_svg_geometry(
                0,
                vec![crate::SvgLayoutUpdate {
                    root: 20,
                    objects: vec![(21, quad)],
                    result: None,
                }]
            ),
            Err(crate::LayoutError::SourceContract { .. })
        ));
        assert_eq!(tree.retention_metrics(), local);
        // Another Document occupies the remaining page box budget. Quads
        // alone would fit, but the result carries an embedded CSS box.
        let mut page_metrics = crate::LayoutTreeRetentionMetrics {
            box_count: crate::MAX_RETAINED_LAYOUT_BOXES,
            ..local
        };
        let original = page_metrics;
        assert!(matches!(
            tree.append_inline_svg_geometry_with_metrics(0, update(20), &mut page_metrics),
            Err(crate::LayoutError::TreeRetentionBudgetExceeded { .. })
        ));
        assert_eq!(page_metrics, original);
        assert_eq!(tree.retention_metrics(), local);
        assert!(tree.svg_layout_result(20).is_none());
        assert!(tree.pending_svg_viewport(20).is_some());
        assert!(tree.client_rects_for_source(21).is_empty());
        assert!(tree.principal_box_for_source(12).is_some());

        let mut local = local;
        tree.append_inline_svg_geometry_with_metrics(0, update(20), &mut local)
            .unwrap();
        assert_eq!(local, tree.retention_metrics());
        let svg = tree.published_svg_layouts.as_ref().unwrap();
        assert_eq!(svg.at(first).result.as_ref().unwrap().elements[0], 10);
        assert_eq!(svg.at(second).result.as_ref().unwrap().elements[0], 20);
        assert_eq!(tree.client_rects_for_source(21), vec![quad]);
        assert!(tree.principal_box_for_source(22).is_some());
    }

    #[test]
    fn object_geometry_uses_owner_coordinates_and_batch_source_provenance() {
        let mut tree = inline_fragment_tree();
        tree.boxes[0].coordinate_space.local_to_viewport =
            LayoutTransform2D::translation(100.0, 200.0);
        tree.object_geometry.push(crate::LayoutObjectGeometry {
            source: 2,
            owner: LayoutOutputBoxId::from_index(0),
            quad: LayoutQuad {
                points: [
                    LayoutPoint::new(10.0, 20.0),
                    LayoutPoint::new(40.0, 20.0),
                    LayoutPoint::new(40.0, 60.0),
                    LayoutPoint::new(10.0, 60.0),
                ],
            },
        });
        let expected = LayoutQuad {
            points: [
                LayoutPoint::new(110.0, 220.0),
                LayoutPoint::new(140.0, 220.0),
                LayoutPoint::new(140.0, 260.0),
                LayoutPoint::new(110.0, 260.0),
            ],
        };
        assert_eq!(tree.client_rects_for_source(2), vec![expected]);
        assert_eq!(tree.content_quads_for_source(2), vec![expected]);
        let mut outputs = HashMap::from([(1, None), (2, None), (3, None)]);
        tree.source_outputs(&mut outputs);
        assert_eq!(
            tree.client_rects_for_output(outputs[&2].as_ref().unwrap()),
            vec![expected]
        );
        assert_eq!(outputs[&2].as_ref().unwrap().principal_box, None);
        assert!(outputs[&3].is_none());
        assert_eq!(
            tree.boxes.len(),
            1,
            "SVG objects must not become synthetic CSS boxes"
        );
    }

    #[test]
    fn inline_offset_geometry_skips_unprojectable_fragments_and_keeps_one_dimensional_bounds() {
        let tree = inline_fragment_tree();
        let box_id = LayoutOutputBoxId::from_index(0);
        let fragments = [
            LayoutFragmentId::from_index(0),
            LayoutFragmentId::from_index(1),
        ];

        let geometry = tree
            .inline_offset_geometry(box_id, &fragments)
            .expect("the valid fragment after the skipped entry must contribute geometry");

        assert_eq!(
            geometry.layout_origin_in_document,
            LayoutPoint::new(103.0, 204.0)
        );
        assert_eq!(
            geometry.border_origin_in_viewport_ignoring_css_transforms,
            LayoutPoint::new(3.0, 4.0)
        );
        assert_eq!(geometry.size, LayoutSize::new(0.0, 5.0));
    }

    #[test]
    fn offset_size_query_uses_unzoomed_inline_and_principal_box_sizes() {
        use crate::{LayoutQuery, LayoutQueryAnswer};

        let mut tree = inline_fragment_tree();
        tree.boxes[0].geometry.effective_zoom = 2.0;
        tree.boxes[0].geometry.border_box = LayoutRect::new(0.0, 0.0, 70.5, 41.0);
        let query = LayoutQuery::OffsetSize { source: 1 };
        assert_eq!(
            tree.answer_query(&query),
            LayoutQueryAnswer::OffsetSize(Some(LayoutSize::new(0.0, 2.5)))
        );

        tree.boxes[0].geometry.fragments.clear();
        assert_eq!(
            tree.answer_query(&query),
            LayoutQueryAnswer::OffsetSize(Some(LayoutSize::new(35.25, 20.5)))
        );
        assert_eq!(
            tree.answer_query(&LayoutQuery::OffsetSize { source: 2 }),
            LayoutQueryAnswer::OffsetSize(None)
        );
    }
    #[test]
    fn split_inline_queries_use_construction_order_for_all_fragments() {
        let mut tree = inline_fragment_tree();
        let principal = tree.boxes[0].id;
        let mut expected = tree.boxes[0].fragments.clone();
        let (earlier_continuation, later_continuation) = (
            LayoutOutputBoxId::from_index(2),
            LayoutOutputBoxId::from_index(1),
        );
        let mut fragments = Vec::new();
        for box_id in [later_continuation, earlier_continuation] {
            let mut fragment = tree.fragments[1].clone();
            fragment.id = LayoutFragmentId::from_index(tree.fragments.len());
            fragment.kind = LayoutFragmentKind::Box { box_id };
            fragments.push(fragment.id);
            let mut layout_box = tree.boxes[0].clone();
            layout_box.geometry.id = box_id;
            layout_box.geometry.fragments = vec![fragment.id];
            layout_box.principal_source = None;
            tree.boxes.push(layout_box);
            tree.fragments.dense.push(fragment);
        }
        tree.split_inline_boxes
            .insert(1, vec![principal, earlier_continuation, later_continuation]);
        expected.extend(fragments.into_iter().rev());
        let output = tree.source_output(1).unwrap();
        assert_eq!(output.principal_box, Some(principal));
        assert_eq!(output.fragments, expected);
        let mut batch = HashMap::from([(1, None)]);
        tree.source_outputs(&mut batch);
        assert_eq!(batch[&1].as_ref().unwrap().fragments, expected);
    }

    #[test]
    fn principal_lookups_validate_locality_across_gaps_jumps_and_misses() {
        let mut tree = inline_fragment_tree();
        for source in 2..=64 {
            for node in [None, Some(source)] {
                let mut item = tree.boxes[0].clone();
                item.geometry.id = LayoutOutputBoxId::from_index(tree.boxes.len());
                item.principal_source = node;
                tree.boxes.push(item);
            }
        }

        SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(0));
        for source in 1..=64 {
            let item = tree.local_principal_box_for_source(source).unwrap();
            assert_eq!(item.id.index(), 2 * usize::from(source - 1));
        }
        assert!(SOURCE_OUTPUT_BOX_VISITS.with(std::cell::Cell::get) <= 3 * 64);

        for source in [21, 1, 1, 63, 42, 0, 64, 65, 3] {
            let expected = tree
                .boxes
                .iter()
                .find(|b| b.principal_source == Some(source));
            SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(0));
            assert_eq!(
                tree.local_principal_box_for_source(source).map(|b| b.id),
                expected.map(|b| b.id)
            );
            assert!(SOURCE_OUTPUT_BOX_VISITS.with(std::cell::Cell::get) <= tree.boxes.len());
        }
    }

    #[test]
    fn batch_fragment_queries_scan_boxes_once_and_preserve_missing_sources() {
        use crate::{LayoutFlushReason, LayoutQuery, LayoutQueryBatch};
        let mut tree = inline_fragment_tree();
        for source in 2..=64 {
            let mut layout_box = tree.boxes[0].clone();
            layout_box.geometry.id = LayoutOutputBoxId::from_index(tree.boxes.len());
            layout_box.geometry.fragments.clear();
            layout_box.geometry_source = Some(source);
            layout_box.principal_source = Some(source);
            tree.boxes.push(layout_box);
        }
        // Include proxy-only and missing sources as well as repeated queries.
        tree.scroll_proxy_links.push((100, tree.boxes[0].id));
        let queries = LayoutQueryBatch::new(
            (0..=128)
                .flat_map(|source| {
                    [
                        LayoutQuery::ClientRects { source },
                        LayoutQuery::ContentQuads { source },
                        LayoutQuery::BoxModel { source },
                        LayoutQuery::TextRangeRects {
                            source,
                            utf16_range: 0..4,
                        },
                    ]
                })
                .collect(),
        );
        SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(0));
        let expected = queries
            .queries
            .iter()
            .map(|query| tree.answer_query(query))
            .collect::<Vec<_>>();
        // Four queries per source. Each successive principal costs one
        // extra visit past the previous hit. Missing and proxy-only
        // sources visit all boxes exactly once per query.
        let missing = 129 - tree.boxes.len();
        assert_eq!(
            SOURCE_OUTPUT_BOX_VISITS.with(std::cell::Cell::get),
            missing * 4 * tree.boxes.len() + 4 * tree.boxes.len() + (tree.boxes.len() - 1)
        );
        SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(0));
        // The metrics are pass diagnostics, copied unchanged by query batches.
        let metrics = crate::LayoutPassMetrics {
            reason: LayoutFlushReason::Test,
            elapsed: std::time::Duration::ZERO,
            box_tree_elapsed: std::time::Duration::ZERO,
            list_marker_elapsed: std::time::Duration::ZERO,
            form_control_elapsed: std::time::Duration::ZERO,
            inline_preparation_elapsed: std::time::Duration::ZERO,
            numeric_layout_elapsed: std::time::Duration::ZERO,
            numeric_first_pass_elapsed: std::time::Duration::ZERO,
            numeric_followup_passes_elapsed: std::time::Duration::ZERO,
            overflow_detection_elapsed: std::time::Duration::ZERO,

            embedded_frame_elapsed: std::time::Duration::ZERO,
            projection_elapsed: std::time::Duration::ZERO,
            numeric_layout_pass_count: 0,
            subtree_layout_root_count: 0,
            box_count: 0,
            retained_box_count: 0,
            pruned_source_count: 0,
            retained_embedded_box_count: 0,
            retained_numeric_layout_hits: 0,
            retained_numeric_tree: false,
            reused_inline_contexts: 0,
            reused_overflow_projection: false,
            fragment_count: 0,
            paint_event_count: 0,
            paint_culled_event_count: 0,
            paint_text_line_count: 0,
            paint_culled_text_line_count: 0,
            paint_operation_count: 0,
            fallback_count: 0,
        };
        let answers = tree.answer_queries(&queries, metrics);
        assert_eq!(answers.answers, expected);
        assert_eq!(
            SOURCE_OUTPUT_BOX_VISITS.with(std::cell::Cell::get),
            tree.boxes.len()
        );
        assert_eq!(answers.metrics, metrics);
        SOURCE_OUTPUT_BOX_VISITS.with(|count| count.set(0));
        let one = LayoutQueryBatch::new(vec![LayoutQuery::ClientRects { source: 1 }]);
        tree.answer_queries(&one, metrics);
        assert_eq!(SOURCE_OUTPUT_BOX_VISITS.with(std::cell::Cell::get), 1);
    }
}
