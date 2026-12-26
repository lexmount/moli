mod background;
mod border;
mod clip_path;
mod cull;
mod effects;
pub(crate) mod filters;
mod form_controls;
mod gauge_controls;
mod geometry;
mod image;
mod inline_boxes;
mod links;
mod mask;
mod scrollbar;
mod table;
mod text;

use std::{collections::HashMap, fmt::Debug, hash::Hash};

use background::{project_background_color, project_background_layers};
use border::{BorderImageGeometry, border_image_area, project_box_border};
use cull::{PaintCullPlan, PaintCullRegion};
use form_controls::project_form_control_appearance;
use geometry::{BoxAreas, BoxModelBox, canonical_shape, inset_radii};
use image::project_replaced_image;
use inline_boxes::{InlineBorderImages, inline_border_images, project_inline_box_fragments};
use scrollbar::project_scrollbars;
use style::values::generics::image::GenericImage;
use style::{
    computed_value_flags::ComputedValueFlags, device::Device, values::specified::color::SystemColor,
};
use table::project_collapsed_table_borders;
use text::{
    InlineTextPaint, TextClipMaskScope, project_selection, project_text, project_text_clip_mask,
};

use crate::{
    EmbeddedFramePaintRequest, LayoutBoxId, LayoutClipChainId, LayoutClipKind,
    LayoutElementCategory, LayoutError, LayoutFormControlKind, LayoutInputControlKind, LayoutRect,
    LayoutReplacedKind, LayoutWorld, PaintColor, PaintDiagnostic, PaintDiagnosticSeverity,
    PaintEdgeSizes, PaintFragment, PaintPixelGrid, PaintShape, PaintSnapshot,
    capture::ResolvedPaintCapture,
    projection::{PaintProjection, PaintSpace},
    stacking::PaintOrderEvent,
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PaintProjectionMetrics {
    pub(crate) event_count: usize,
    pub(crate) culled_event_count: usize,
    pub(crate) text_line_count: usize,
    pub(crate) culled_text_line_count: usize,
}

pub(crate) struct PaintProjectionResult {
    pub(crate) snapshot: PaintSnapshot,
    pub(crate) metrics: PaintProjectionMetrics,
}

/// Paint-property-tree cursor for clips within a stacking context.
///
/// Projection gives every clip a stable chain node. Keep
/// the common prefix active across adjacent paint-order events instead of
/// serializing the complete ancestor chain around every box fragment. The
/// cursor is cleared at stacking-context boundaries so effect/mask layers keep
/// their original nesting contract.
#[derive(Default)]
struct ActivePaintClipChain {
    nodes: Vec<LayoutClipChainId>,
    // Open layout effects between this source and the nearest backdrop root.
    backdrop_depth: usize,
    // A box can own both a CSS clip on itself and an overflow clip on its
    // descendants. Only the clips enclosing the filter move to its output.
    filter_output_clips: Vec<LayoutClipKind>,
}

impl ActivePaintClipChain {
    fn transition_to<N>(
        &mut self,
        projection: &PaintProjection<'_, N>,
        clip: Option<LayoutClipChainId>,
        snapshot: &mut PaintSnapshot,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let next = paint_clip_chain(projection, clip, &self.filter_output_clips);
        let common_prefix = self
            .nodes
            .iter()
            .zip(&next)
            .take_while(|(current, next)| current == next)
            .count();
        for _ in common_prefix..self.nodes.len() {
            snapshot.push_fragment(PaintFragment::PopLayer);
        }
        self.nodes.truncate(common_prefix);
        for id in next.into_iter().skip(common_prefix) {
            push_clip_node(projection, id, snapshot);
            self.nodes.push(id);
        }
    }

    fn clear(&mut self, snapshot: &mut PaintSnapshot) {
        pop_clips(self.nodes.len(), snapshot);
        self.nodes.clear();
    }

    fn push_filter_output_clips<N>(
        &mut self,
        projection: &PaintProjection<'_, N>,
        clip: Option<LayoutClipChainId>,
        snapshot: &mut PaintSnapshot,
    ) -> usize
    where
        N: Copy + Debug + Eq + Hash,
    {
        let previous_count = self.filter_output_clips.len();
        for id in paint_clip_chain(projection, clip, &self.filter_output_clips) {
            push_clip_node(projection, id, snapshot);
            self.filter_output_clips
                .push(projection.clip_chain[id.index()].kind);
        }
        self.filter_output_clips.len() - previous_count
    }

    fn pop_filter_output_clips(&mut self, count: usize, snapshot: &mut PaintSnapshot) {
        pop_clips(count, snapshot);
        self.filter_output_clips
            .truncate(self.filter_output_clips.len() - count);
    }
}

impl PaintSpace {
    /// Snap to the device pixel grid before applying property transforms.
    /// The result is still in CSS pixels and includes the paint offset.
    fn pixel_snapped_rect(self, rect: LayoutRect, grid: PaintPixelGrid) -> Option<LayoutRect> {
        grid.snap_rect(self.pre_transform_rect(rect))
    }

    fn local_rect(self, rect: LayoutRect) -> LayoutRect {
        LayoutRect {
            x: rect.x - self.paint_offset.x,
            y: rect.y - self.paint_offset.y,
            ..rect
        }
    }

    fn pixel_snapped_box_shape(
        self,
        shape: PaintShape,
        grid: PaintPixelGrid,
    ) -> Option<PaintShape> {
        match shape {
            PaintShape::Rect(rect) => self.pixel_snapped_rect(rect, grid).map(PaintShape::Rect),
            PaintShape::RoundedRect { rect, radii } => self
                .pixel_snapped_rect(rect, grid)
                .map(|rect| PaintShape::RoundedRect { rect, radii }),
            // BoxAreas only constructs rectilinear or rounded box geometry.
            // Arbitrary paths retain their own authored coordinate contract.
            PaintShape::Path(_) => None,
        }
    }

    fn pixel_snapped_box_clip(self, shape: PaintShape, grid: PaintPixelGrid) -> PaintShape {
        self.pixel_snapped_box_shape(shape, grid)
            .unwrap_or(PaintShape::Rect(LayoutRect::ZERO))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnavailableReplacedContentPaint {
    OpaquePlaceholder,
    // A newly-created HTML canvas is transparent black. Until its backing
    // store becomes an owned paint resource, preserve that clear state instead
    // of inventing opaque content that CSS filters can amplify.
    TransparentCanvas,
}

pub(crate) use links::LinkProjection;

pub(crate) fn project_paint_snapshot<N>(
    projection: &PaintProjection<'_, N>,
    mut capture: ResolvedPaintCapture,
    content_size: crate::LayoutSize,
    links: Option<LinkProjection>,
    frame: Option<EmbeddedFramePaintRequest>,
    paint_frame: &mut dyn FnMut(
        LayoutBoxId,
        EmbeddedFramePaintRequest,
    ) -> Result<Option<PaintSnapshot>, LayoutError>,
) -> Result<PaintProjectionResult, LayoutError>
where
    N: Copy + Debug + Eq + Hash,
{
    let root = projection.world.root;
    let (canvas_color, propagated_background) =
        canvas_background(projection.world, root, &capture, frame);
    let inline_images = inline_border_images(projection);
    let mut cull_plan = PaintCullPlan::build(projection, &inline_images);
    cull_plan.expand_capture(&mut capture)?;
    let mut snapshot = PaintSnapshot::new(projection.viewport, canvas_color);
    snapshot.retain_text_semantics = links.is_some();
    snapshot.surface = capture.surface;
    snapshot.raster_crop = capture.raster_crop;
    snapshot.viewport_to_surface = capture.viewport_to_surface;
    snapshot.content_size = content_size;
    snapshot
        .diagnostics
        .extend_from_slice(projection.diagnostics);
    let mut metrics = PaintProjectionMetrics {
        event_count: projection.metadata.event_count(),
        ..PaintProjectionMetrics::default()
    };
    let mut current_cull =
        PaintCullRegion::for_capture(capture.viewport_rect, snapshot.pixel_grid());
    if let Some(rect) = frame.and_then(|frame| frame.cull_rect) {
        current_cull = current_cull.intersect(rect);
    }
    if capture.clip_to_viewport {
        if let Some(rect) = PaintCullRegion::for_capture(
            LayoutRect::new(
                0.0,
                0.0,
                capture.surface.css_width,
                capture.surface.css_height,
            ),
            PaintPixelGrid::new(capture.surface.device_scale),
        )
        .local_rect(capture.viewport_to_surface)
        {
            current_cull = current_cull.intersect(rect);
        }
        snapshot.push_fragment(PaintFragment::PushClip {
            shape: PaintShape::Rect(capture.viewport_rect),
            transform: capture.viewport_to_surface,
        });
    }
    if let Some(background) = propagated_background {
        let transform = capture.viewport_to_surface;
        let paint_space = PaintSpace::ROOT.with_outer_transform(transform);
        let mut canvas = capture.viewport_rect;
        if capture.print_document {
            // A short final band can start anywhere in the document. Allow
            // another full printable page beyond its end, including when
            // horizontal overflow causes the PDF to shrink the document.
            let width_fit = (canvas.width / projection.viewport.css_width as f32).max(1.0);
            canvas.height += (projection.viewport.css_height as f32 + 1.0) * width_fit;
            canvas.width += 1.0;
        }
        let mut text_clip_mask = |snapshot: &mut PaintSnapshot| {
            project_background_text_clip_mask(
                projection,
                background,
                &[],
                TextClipMaskScope::AllGlyphs,
                current_cull,
                &mut metrics,
                snapshot,
            );
        };
        project_background_layers(
            &projection.world.boxes[background],
            BoxAreas::for_rect(canvas),
            // A crop changes coverage only. Anchor gradients and repeated
            // images to the same canvas as the uncropped capture.
            capture
                .clip_source_bounds
                .or_else(|| capture.print_document.then_some(capture.viewport_rect)),
            paint_space,
            projection.css_images,
            &mut snapshot,
            &mut text_clip_mask,
        );
        if capture.print_document {
            snapshot.print_canvas_end = snapshot.fragments.len();
        }
    }

    let mut context_cull_regions = Vec::new();
    let mut context_layers = Vec::new();
    let mut active_clips = ActivePaintClipChain {
        // The viewport clip sits between the canvas fill and document content.
        backdrop_depth: usize::from(capture.clip_to_viewport),
        ..Default::default()
    };
    let mut events = projection.metadata.ordered_events().enumerate();
    let mut inline_text = HashMap::new();
    while let Some((event_index, event)) = events.next() {
        if let PaintOrderEvent::PushStackingContext(_) = event {
            // Context boundaries reset per-fragment clips even when the
            // complete balanced range is outside this capture.
            active_clips.clear(&mut snapshot);
            let context = cull_plan.context(event_index);
            if cull_plan.event_misses(event_index, current_cull) {
                let pop_index = context.matching_pop;
                metrics.culled_event_count = metrics
                    .culled_event_count
                    .saturating_add(pop_index - event_index + 1);
                events.nth(pop_index - event_index - 1);
                continue;
            }
            context_cull_regions.push(current_cull);
            if context.disables_descendant_culling {
                // Like Blink's infinite cull rect below a pixel-moving
                // filter/perspective boundary: source pixels outside the
                // capture may still contribute to visible output.
                current_cull = PaintCullRegion::Infinite;
            }
        } else if !matches!(event, PaintOrderEvent::PopStackingContext(_))
            && cull_plan.event_misses(event_index, current_cull)
        {
            metrics.culled_event_count = metrics.culled_event_count.saturating_add(1);
            continue;
        }

        let contents_cull = if let PaintOrderEvent::BoxContents(id) = event
            && projection.world.boxes[id]
                .element_semantics()
                .and_then(|element| element.replaced)
                .is_some_and(|kind| {
                    matches!(kind, LayoutReplacedKind::Frame | LayoutReplacedKind::Svg)
                }) {
            let clipped = clipped_replaced_cull_region(
                projection,
                current_cull,
                projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
                &active_clips.filter_output_clips,
                snapshot.pixel_grid(),
            );
            if cull_plan.event_misses(event_index, clipped) {
                metrics.culled_event_count = metrics.culled_event_count.saturating_add(1);
                continue;
            }
            clipped
        } else {
            current_cull
        };

        match event {
            PaintOrderEvent::BoxOutsetShadow(id) => {
                active_clips.transition_to(
                    projection,
                    projection
                        .geometry(projection.world.boxes.index_of(id))
                        .clip_chain,
                    &mut snapshot,
                );
                project_outset_box_shadows(projection, id, &mut snapshot);
            }
            PaintOrderEvent::PushStackingContext(id) => {
                // Do not constrain the source under an ancestor filter, or
                // use screen pixel bounds to constrain the vector print path.
                let mut effect_capture = capture;
                if !capture.print_document && current_cull != PaintCullRegion::Infinite {
                    effect_capture.viewport_rect = cull_plan.effect_viewport(
                        event_index,
                        capture.viewport_rect,
                        snapshot.pixel_grid(),
                    );
                }
                let effects = cull_plan.effects_mut(event_index);
                context_layers.push(effects.open(
                    projection,
                    id,
                    effect_capture,
                    &mut active_clips,
                    &mut snapshot,
                ));
            }
            PaintOrderEvent::BoxBackground(id) => {
                let index = projection.world.boxes.index_of(id);
                active_clips.transition_to(
                    projection,
                    projection.geometry(index).clip_chain,
                    &mut snapshot,
                );
                if let Some(links) = &links
                    && let Some(fragment) = projection.metadata.boxes[index].direct_fragment
                {
                    links.append(projection, fragment, &mut snapshot);
                }
                project_box_background(
                    projection,
                    id,
                    &active_clips.filter_output_clips,
                    propagated_background,
                    capture.include_backgrounds,
                    current_cull,
                    &mut metrics,
                    &mut snapshot,
                );
            }
            PaintOrderEvent::BoxContents(id) => {
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
                    &mut snapshot,
                );
                if let Some(links) = &links {
                    for fragment in projection.inline_fragments(id) {
                        if matches!(fragment.kind, crate::LayoutFragmentKind::Text { .. }) {
                            links.append(projection, fragment.id, &mut snapshot);
                        }
                    }
                }
                project_box_contents(
                    projection,
                    id,
                    contents_cull,
                    paint_frame,
                    capture.include_backgrounds,
                    propagated_background,
                    &mut snapshot,
                )?;
            }
            PaintOrderEvent::InlineContents(id) => {
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
                    &mut snapshot,
                );
                if let Some(links) = &links {
                    for fragment in projection.inline_fragments(id) {
                        if matches!(fragment.kind, crate::LayoutFragmentKind::InlineBox { .. }) {
                            links.append(projection, fragment.id, &mut snapshot);
                        }
                    }
                }
                project_inline_contents(
                    projection,
                    id,
                    &active_clips.filter_output_clips,
                    None,
                    capture.include_backgrounds,
                    current_cull,
                    &mut metrics,
                    &inline_images,
                    &mut snapshot,
                );
            }
            PaintOrderEvent::BoxText(id) => {
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
                    &mut snapshot,
                );
                project_box_text(projection, id, current_cull, &mut metrics, &mut snapshot);
            }
            PaintOrderEvent::BoxCaret(id) | PaintOrderEvent::InlineSelection { owner: id, .. } => {
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
                    &mut snapshot,
                );
                let space = &projection.paint_spaces[projection.world.boxes.index_of(id) + 1];
                let range = match event {
                    PaintOrderEvent::InlineSelection { start, end, .. } => Some(start..end),
                    _ => None,
                };
                project_selection(
                    &projection.world.boxes[id],
                    space
                        .with_outer_transform(snapshot.viewport_to_surface)
                        .local_transform(),
                    current_cull.local_rect(space.local_transform()),
                    &mut snapshot,
                    range.as_ref(),
                );
            }
            PaintOrderEvent::InlineBox { owner, fragment } => {
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(owner)].content_clip,
                    &mut snapshot,
                );
                if let Some(links) = &links {
                    links.append(
                        projection,
                        projection.inline_fragments(owner)[fragment].id,
                        &mut snapshot,
                    );
                }
                project_inline_contents(
                    projection,
                    owner,
                    &active_clips.filter_output_clips,
                    Some(fragment),
                    capture.include_backgrounds,
                    current_cull,
                    &mut metrics,
                    &inline_images,
                    &mut snapshot,
                );
            }
            PaintOrderEvent::InlineText { owner, line, item } => {
                let layout_box = &projection.world.boxes[owner];
                active_clips.transition_to(
                    projection,
                    projection.metadata.boxes[projection.world.boxes.index_of(owner)].content_clip,
                    &mut snapshot,
                );
                let space = projection.paint_spaces[projection.world.boxes.index_of(owner) + 1]
                    .with_outer_transform(snapshot.viewport_to_surface);
                let viewport_transform = projection.paint_spaces
                    [projection.world.boxes.index_of(owner) + 1]
                    .local_transform();
                let text = inline_text.entry(owner).or_insert_with(|| {
                    InlineTextPaint::new(
                        layout_box.inline_layout.as_ref().unwrap(),
                        snapshot.retain_text_semantics,
                    )
                });
                text.project_run(
                    layout_box,
                    line,
                    item,
                    space.local_transform(),
                    current_cull.local_rect(viewport_transform),
                    &mut metrics,
                    &mut snapshot,
                );
            }
            PaintOrderEvent::TableCollapsedBorders(id) => {
                active_clips.transition_to(
                    projection,
                    projection
                        .geometry(projection.world.boxes.index_of(id))
                        .clip_chain,
                    &mut snapshot,
                );
                project_collapsed_table_borders(projection, id, &mut snapshot);
            }
            PaintOrderEvent::Scrollbar(id) => {
                let index = projection.world.boxes.index_of(id);
                let geometry = projection.geometry(index);
                let is_root = id == projection.world.root;
                if (!is_root || capture.paint_root_scrollbars)
                    && let Some(controls) = projection.scrollbar_controls(index)
                    && projection.world.boxes[index].style.is_visible()
                {
                    active_clips.transition_to(projection, controls.clip_chain, &mut snapshot);
                    let space = if is_root {
                        PaintSpace::ROOT
                    } else {
                        projection.paint_spaces[geometry.coordinate_space.index()]
                    };
                    project_scrollbars(
                        controls,
                        space.with_outer_transform(snapshot.viewport_to_surface),
                        &mut snapshot,
                    );
                }
            }
            PaintOrderEvent::BoxOutline(id) | PaintOrderEvent::EndBoxGroup(id) => {
                let geometry = projection.geometry(projection.world.boxes.index_of(id));
                active_clips.transition_to(projection, geometry.clip_chain, &mut snapshot);
                project_box_outline(projection, id, &mut snapshot);
            }
            PaintOrderEvent::PopStackingContext(id) => {
                active_clips.clear(&mut snapshot);
                context_layers
                    .pop()
                    .expect("stacking events are structurally balanced")
                    .close(projection, id, capture, &mut active_clips, &mut snapshot);
                debug_assert!(projection.world.boxes[id].creates_stacking_context(
                    id == projection.world.root,
                    projection.world.boxes[id].parent.is_some_and(|parent| {
                        let display = projection.world.boxes[parent].style.display();
                        display.is_flex_container() || display.is_grid_container()
                    })
                ));
                current_cull = context_cull_regions
                    .pop()
                    .expect("stacking cull regions are structurally balanced");
            }
        }
    }
    active_clips.clear(&mut snapshot);
    debug_assert!(active_clips.filter_output_clips.is_empty());
    debug_assert!(context_layers.is_empty());
    debug_assert!(context_cull_regions.is_empty());
    if capture.clip_to_viewport {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
    Ok(PaintProjectionResult { snapshot, metrics })
}

fn clipped_replaced_cull_region<N: Copy + Debug + Eq + Hash>(
    projection: &PaintProjection<'_, N>,
    mut region: PaintCullRegion,
    mut clip: Option<LayoutClipChainId>,
    filter_output_clips: &[LayoutClipKind],
    grid: PaintPixelGrid,
) -> PaintCullRegion {
    // A pixel-moving filter takes its source beyond the capture bounds.
    if region == PaintCullRegion::Infinite {
        return region;
    }
    while let Some(id) = clip {
        let node = &projection.clip_chain[id.index()];
        match node.kind {
            LayoutClipKind::Viewport => {}
            kind if filter_output_clips.contains(&kind) => {}
            _ => {
                let space = projection.paint_spaces[node.coordinate_space.index()];
                // Match the coordinates used by push_clip_node, including
                // snapping the overflow edge before the CSS transform.
                let (rect, transform) = if matches!(node.kind, LayoutClipKind::Overflow(_)) {
                    let Some(rect) = space.pixel_snapped_rect(node.rect, grid) else {
                        return PaintCullRegion::Empty;
                    };
                    (rect, space.property_transform())
                } else {
                    (node.rect, space.local_transform())
                };
                region = cull::clip_cull_region(region, transform, rect, grid);
            }
        }
        clip = node.parent;
    }
    region
}

fn paint_clip_chain<N>(
    projection: &PaintProjection<'_, N>,
    clip: Option<LayoutClipChainId>,
    filter_output_clips: &[LayoutClipKind],
) -> Vec<LayoutClipChainId>
where
    N: Copy + Debug + Eq + Hash,
{
    let mut chain = Vec::new();
    let mut current = clip;
    while let Some(id) = current {
        let node = &projection.clip_chain[id.index()];
        // The viewport and any clips around a filter already wrap this paint.
        if node.kind != LayoutClipKind::Viewport && !filter_output_clips.contains(&node.kind) {
            chain.push(id);
        }
        current = node.parent;
    }
    chain.reverse();
    chain
}

fn push_clip_node<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutClipChainId,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let node = &projection.clip_chain[id.index()];
    let paint_space = projection.paint_spaces[node.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface);
    let overflow_owner = match node.kind {
        LayoutClipKind::Overflow(owner) => Some(owner),
        _ => None,
    };
    let shape = overflow_owner.map_or(PaintShape::Rect(node.rect), |owner| {
        let layout_box = &projection.world.boxes[owner.index()];
        let border_radii = layout_box.style.border_radii(
            layout_box.final_layout.size.width,
            layout_box.final_layout.size.height,
        );
        canonical_shape(
            node.rect,
            inset_radii(
                border_radii,
                PaintEdgeSizes::new(
                    layout_box.final_layout.border.top,
                    layout_box.final_layout.border.right,
                    layout_box.final_layout.border.bottom,
                    layout_box.final_layout.border.left,
                ),
            ),
        )
    });
    // Overflow edges share the box's snapped paint geometry. Fractional clips
    // otherwise blend an edge differently when atomic paint ordering keeps a
    // background and its text in one clip layer instead of reopening it.
    let (shape, transform) = if overflow_owner.is_some() {
        (
            paint_space.pixel_snapped_box_clip(shape, snapshot.pixel_grid()),
            paint_space.property_transform(),
        )
    } else {
        (shape, paint_space.local_transform())
    };
    snapshot.push_fragment(PaintFragment::PushClip { shape, transform });
}

fn push_clip_chain<N>(
    projection: &PaintProjection<'_, N>,
    clip: Option<LayoutClipChainId>,
    filter_output_clips: &[LayoutClipKind],
    snapshot: &mut PaintSnapshot,
) -> usize
where
    N: Copy + Debug + Eq + Hash,
{
    let chain = paint_clip_chain(projection, clip, filter_output_clips);
    for id in &chain {
        push_clip_node(projection, *id, snapshot);
    }
    chain.len()
}

fn pop_clips(count: usize, snapshot: &mut PaintSnapshot) {
    for _ in 0..count {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
}

fn system_canvas_color(dark: bool) -> PaintColor {
    crate::style::absolute_paint_color(Device::system_color_for_scheme(SystemColor::Canvas, dark))
}

fn uses_dark_scheme(style: &crate::ResolvedLayoutStyle) -> bool {
    style.stylo_computed_values().is_some_and(|computed| {
        computed
            .flags
            .contains(ComputedValueFlags::USES_DARK_COLOR_SCHEME)
    })
}

fn canvas_background<N>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    capture: &ResolvedPaintCapture,
    frame: Option<EmbeddedFramePaintRequest>,
) -> (PaintColor, Option<LayoutBoxId>)
where
    N: Copy + Debug + Eq + Hash,
{
    let mut base_background_color = capture.base_background_color;
    if !capture.include_backgrounds {
        return (base_background_color, None);
    }
    let root_box = &world.boxes[root];
    // A display:none root is only a layout carrier. The document's meta
    // scheme still applies, but the carrier contributes no CSS background.
    let suppressed = root_box.style.display() == crate::LayoutDisplay::None;
    let dark = if suppressed {
        world.unboxed_root_uses_dark_scheme
    } else {
        uses_dark_scheme(&root_box.style)
    };
    // CSS Color Adjustment §2.4. Composite the propagated CSS background once,
    // over the child's own Canvas when it differs from the embedding scheme.
    let adjust = match frame {
        Some(frame) => frame.owner_is_dark.is_some_and(|owner| owner != dark),
        None => dark && base_background_color != PaintColor::TRANSPARENT,
    };
    if adjust {
        base_background_color = system_canvas_color(dark);
    }
    let is_html_root = root_box
        .element_semantics()
        .is_some_and(|element| element.is_html_element("html"));
    if suppressed || !is_html_root {
        return (base_background_color, None);
    }
    if style_has_canvas_background(&root_box.style) {
        return (
            composite_canvas_background(root_box.style.background_color(), base_background_color),
            Some(root),
        );
    }

    let mut stack = root_box.children.iter().rev().copied().collect::<Vec<_>>();
    while let Some(id) = stack.pop() {
        let layout_box = &world.boxes[id];
        if layout_box
            .element_semantics()
            .is_some_and(|element| element.is_html_element("body"))
        {
            if style_has_canvas_background(&layout_box.style) {
                return (
                    composite_canvas_background(
                        layout_box.style.background_color(),
                        base_background_color,
                    ),
                    Some(id),
                );
            }
            break;
        }
        stack.extend(layout_box.children.iter().rev().copied());
    }
    (base_background_color, None)
}

fn composite_canvas_background(color: PaintColor, base: PaintColor) -> PaintColor {
    let base_alpha = base.alpha * (1.0 - color.alpha);
    let alpha = color.alpha + base_alpha;
    if alpha == 0.0 {
        return PaintColor::TRANSPARENT;
    }
    let component =
        |foreground, background| (foreground * color.alpha + background * base_alpha) / alpha;
    PaintColor::new(
        component(color.red, base.red),
        component(color.green, base.green),
        component(color.blue, base.blue),
        alpha,
    )
}

fn style_has_canvas_background(style: &crate::ResolvedLayoutStyle) -> bool {
    if style.background_color().alpha > 0.0 {
        return true;
    }
    style.stylo_computed_values().is_some_and(|computed| {
        computed
            .get_background()
            .background_image
            .0
            .iter()
            .any(|image| !matches!(image, GenericImage::None))
    })
}

fn project_box_background<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    filter_output_clips: &[LayoutClipKind],
    propagated_background: Option<LayoutBoxId>,
    include_backgrounds: bool,
    cull: PaintCullRegion,
    metrics: &mut PaintProjectionMetrics,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface);
    let areas = BoxAreas::for_box(projection, id);
    let rect = areas.border_rect;
    let radii = areas.border_radii;

    let shadows = layout_box.style.box_shadows(
        paint_space.pre_transform_rect(rect),
        radii,
        paint_space.property_transform(),
    );

    if include_backgrounds && propagated_background != Some(id) {
        let mut color = layout_box.style.background_color();
        match unavailable_replaced_content_paint(projection, id) {
            Some(UnavailableReplacedContentPaint::OpaquePlaceholder) => {
                report_replaced_placeholder(&layout_box.source_label, snapshot);
                if color.alpha <= 0.0 {
                    color = PaintColor::new(0.82, 0.84, 0.87, 1.0);
                }
            }
            Some(UnavailableReplacedContentPaint::TransparentCanvas) => {
                snapshot.push_diagnostic(PaintDiagnostic::new(
                    "canvas-content-unavailable",
                    format!(
                        "{} uses a transparent fallback because the canvas backing store is not connected to paint",
                        layout_box.source_label
                    ),
                    PaintDiagnosticSeverity::Warning,
                ));
            }
            None => {}
        }
        let mut text_clip_mask = |snapshot: &mut PaintSnapshot| {
            project_background_text_clip_mask(
                projection,
                id,
                filter_output_clips,
                TextClipMaskScope::AllGlyphs,
                cull,
                metrics,
                snapshot,
            );
        };
        project_background_color(
            layout_box,
            areas,
            paint_space,
            color,
            snapshot,
            &mut text_clip_mask,
        );
        project_background_layers(
            layout_box,
            areas,
            None,
            paint_space,
            projection.css_images,
            snapshot,
            &mut text_clip_mask,
        );
    }

    let layout = layout_box.final_layout;
    let widths = PaintEdgeSizes::new(
        layout.border.top,
        layout.border.right,
        layout.border.bottom,
        layout.border.left,
    );
    for shadow in shadows.iter().filter(|shadow| shadow.inset).rev() {
        snapshot.push_fragment(PaintFragment::BoxShadow(shadow.clone()));
    }
    if !layout_box.collapsed_table_border_part {
        let border_image =
            border_image_area(&layout_box.style, rect, widths).map(|area| BorderImageGeometry {
                area,
                widths,
                fragment_clip: None,
            });
        project_box_border(
            layout_box,
            rect,
            widths,
            radii,
            border_image,
            paint_space,
            projection.css_images,
            || {
                cull.local_rect(
                    projection.paint_spaces[geometry.coordinate_space.index()].local_transform(),
                )
            },
            snapshot,
        );
    }
}

/// Replays only descendant text ink for a `background-clip:text` mask.
///
/// This mirrors Blink's `PaintPhase::kTextClip` traversal without retaining a
/// second layout tree: each box reuses its pass-owned Parley output and exact
/// coordinate space, while ordinary foreground paint remains in paint order.
fn project_background_text_clip_mask<N>(
    projection: &PaintProjection<'_, N>,
    root: LayoutBoxId,
    filter_output_clips: &[LayoutClipKind],
    scope: TextClipMaskScope,
    cull: PaintCullRegion,
    metrics: &mut PaintProjectionMetrics,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    project_box_text_clip_mask(
        projection,
        root,
        filter_output_clips,
        scope,
        cull,
        metrics,
        snapshot,
    );

    // A block/background root owns every descendant IFC. A flattened inline
    // instead selects its runs from the shared root IFC, then includes only
    // independent IFCs rooted inside that inline's box subtree.
    let mut stack: Vec<LayoutBoxId> = match scope {
        TextClipMaskScope::AllGlyphs => projection.world.boxes[root]
            .children
            .iter()
            .rev()
            .copied()
            .collect(),
        TextClipMaskScope::InlineBox(target) => projection.world.boxes[target]
            .children
            .iter()
            .rev()
            .copied()
            .collect(),
    };
    while let Some(id) = stack.pop() {
        let layout_box = &projection.world.boxes[id];
        stack.extend(layout_box.children.iter().rev().copied());
        project_box_text_clip_mask(
            projection,
            id,
            filter_output_clips,
            TextClipMaskScope::AllGlyphs,
            cull,
            metrics,
            snapshot,
        );
    }
}

fn project_box_text_clip_mask<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    filter_output_clips: &[LayoutClipKind],
    scope: TextClipMaskScope,
    cull: PaintCullRegion,
    metrics: &mut PaintProjectionMetrics,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let viewport_transform =
        projection.paint_spaces[geometry.coordinate_space.index()].local_transform();
    let local_cull = cull.local_rect(viewport_transform);
    let transform = snapshot.viewport_to_surface.concatenate(viewport_transform);
    let clip_count = push_clip_chain(
        projection,
        projection.metadata.boxes[projection.world.boxes.index_of(id)].content_clip,
        filter_output_clips,
        snapshot,
    );
    project_text_clip_mask(layout_box, transform, local_cull, metrics, snapshot, scope);
    pop_clips(clip_count, snapshot);
}

fn project_outset_box_shadows<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface);
    let areas = BoxAreas::for_box(projection, id);
    for shadow in layout_box
        .style
        .box_shadows(
            paint_space.pre_transform_rect(areas.border_rect),
            areas.border_radii,
            paint_space.property_transform(),
        )
        .into_iter()
        .filter(|shadow| !shadow.inset)
        .rev()
    {
        snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
    }
}

fn push_diagnostic_once(snapshot: &mut PaintSnapshot, code: &'static str, message: String) {
    if snapshot.diagnostics.iter().any(|item| item.code == code) {
        return;
    }
    snapshot.push_diagnostic(PaintDiagnostic::new(
        code,
        message,
        PaintDiagnosticSeverity::Warning,
    ));
}

fn project_box_outline<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface);
    let radii = layout_box
        .style
        .border_radii(geometry.border_box.width, geometry.border_box.height);
    if let Some(outline) = layout_box.style.outline_fragment(
        paint_space.pre_transform_rect(geometry.border_box),
        radii,
        paint_space.property_transform(),
    ) {
        snapshot.push_fragment(outline);
    }
}

fn project_box_contents<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    cull: PaintCullRegion,
    paint_frame: &mut dyn FnMut(
        LayoutBoxId,
        EmbeddedFramePaintRequest,
    ) -> Result<Option<PaintSnapshot>, LayoutError>,
    include_backgrounds: bool,
    propagated_background: Option<LayoutBoxId>,
    snapshot: &mut PaintSnapshot,
) -> Result<(), LayoutError>
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return Ok(());
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let viewport_space = projection.paint_spaces[geometry.coordinate_space.index()];
    let paint_space = viewport_space.with_outer_transform(snapshot.viewport_to_surface);
    let transform = paint_space.local_transform();
    if layout_box
        .element_semantics()
        .and_then(|element| element.replaced)
        == Some(LayoutReplacedKind::Frame)
    {
        let Some(content) = viewport_space.pixel_snapped_rect(
            BoxAreas::for_box(projection, id).content_rect,
            snapshot.pixel_grid(),
        ) else {
            return Ok(());
        };
        let origin = crate::LayoutTransform2D::translation(content.x, content.y);
        let local_to_viewport = viewport_space.property_transform().concatenate(origin);
        let request = EmbeddedFramePaintRequest {
            include_backgrounds,
            cull_rect: cull.local_rect(local_to_viewport),
            owner_is_dark: Some(uses_dark_scheme(&layout_box.style)),
        };
        if let Some(child) = paint_frame(id, request)? {
            snapshot.append_embedded_snapshot(
                child,
                crate::PaintRect::new(0.0, 0.0, content.width, content.height),
                snapshot.viewport_to_surface.concatenate(local_to_viewport),
            );
        } else if include_backgrounds {
            project_replaced_placeholder(projection, id, paint_space, snapshot);
        }
    } else {
        project_replaced_image(
            projection,
            id,
            paint_space,
            include_backgrounds && propagated_background != Some(id),
            snapshot,
        );
    }
    project_form_control_appearance(
        layout_box,
        geometry.border_box,
        geometry.content_box,
        transform,
        snapshot,
    );
    Ok(())
}

fn report_replaced_placeholder(label: &str, snapshot: &mut PaintSnapshot) {
    snapshot.push_diagnostic(PaintDiagnostic::new(
        "replaced-content-placeholder",
        format!(
            "{label} uses deterministic placeholder paint because replaced content is unavailable"
        ),
        PaintDiagnosticSeverity::Warning,
    ));
}

fn project_replaced_placeholder<N: Copy + Debug + Eq + Hash>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    paint_space: PaintSpace,
    snapshot: &mut PaintSnapshot,
) {
    let layout_box = &projection.world.boxes[id];
    report_replaced_placeholder(&layout_box.source_label, snapshot);
    if !style_has_canvas_background(&layout_box.style)
        && let Some(shape) = paint_space.pixel_snapped_box_shape(
            BoxAreas::for_box(projection, id).shape(BoxModelBox::Content),
            snapshot.pixel_grid(),
        )
    {
        snapshot.push_fragment(PaintFragment::Fill {
            fill_rule: crate::PaintFillRule::NonZero,
            shape,
            brush: crate::PaintBrush::Solid(PaintColor::new(0.82, 0.84, 0.87, 1.0)),
            transform: paint_space.property_transform(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn project_inline_contents<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    filter_output_clips: &[LayoutClipKind],
    selected_fragment: Option<usize>,
    include_backgrounds: bool,
    cull: PaintCullRegion,
    metrics: &mut PaintProjectionMetrics,
    inline_images: &InlineBorderImages,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let space = &projection.paint_spaces[projection.world.boxes.index_of(id) + 1];
    let local_cull = cull.local_rect(space.local_transform());
    let paint_space = space.with_outer_transform(snapshot.viewport_to_surface);
    let mut text_clip_mask = |scope: TextClipMaskScope, snapshot: &mut PaintSnapshot| {
        project_background_text_clip_mask(
            projection,
            id,
            filter_output_clips,
            scope,
            cull,
            metrics,
            snapshot,
        );
    };
    project_inline_box_fragments(
        projection,
        id,
        selected_fragment,
        paint_space,
        include_backgrounds,
        inline_images,
        snapshot,
        local_cull,
        &mut text_clip_mask,
    );
}

fn project_box_text<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    cull: PaintCullRegion,
    metrics: &mut PaintProjectionMetrics,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let viewport_transform =
        projection.paint_spaces[geometry.coordinate_space.index()].local_transform();
    let transform = projection.paint_spaces[geometry.coordinate_space.index()]
        .with_outer_transform(snapshot.viewport_to_surface)
        .local_transform();
    project_text(
        layout_box,
        transform,
        cull.local_rect(viewport_transform),
        metrics,
        snapshot,
    );
}

fn unavailable_replaced_content_paint<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
) -> Option<UnavailableReplacedContentPaint>
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.is_replaced() {
        return None;
    }
    let semantics = layout_box.element_semantics()?;
    let fallback = match semantics.category {
        LayoutElementCategory::FormControl(LayoutFormControlKind::Input(
            LayoutInputControlKind::Image,
        )) => Some(UnavailableReplacedContentPaint::OpaquePlaceholder),
        LayoutElementCategory::FormControl(_) => None,
        _ => match semantics.replaced {
            Some(LayoutReplacedKind::Canvas) => {
                Some(UnavailableReplacedContentPaint::TransparentCanvas)
            }
            // Ordinary HTML image fallback paint belongs to image projection:
            // it is a content-box outline, not an invented CSS background.
            Some(
                LayoutReplacedKind::Image | LayoutReplacedKind::Svg | LayoutReplacedKind::Frame,
            ) => None,
            Some(_) => Some(UnavailableReplacedContentPaint::OpaquePlaceholder),
            None => None,
        },
    }?;
    let ready = projection.replaced_image(id).is_some();
    (!ready).then_some(fallback)
}
