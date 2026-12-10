//! Builds output from completed numeric layout and clamped scroll geometry.
//!
//! Numeric locations remain in parent layout CSS pixels. Positioning adds only
//! the node's local delta; ancestor translations arrive through the parent space.
//! Layout metrics separately accumulate those positioning deltas without authored
//! CSS transforms. Visual document mappings include element scrolling but exclude
//! viewport scrolling; viewport mappings include both. Paint derives from the same
//! placement, with its own snapping and property-space boundaries.
//!
//! Overflow feedback stays independent of this output pass. Projection publishes
//! a FrozenLayoutTree and can retain the inputs for an active screen paint
//! consumer. Clip inheritance and paint order remain separate relations.

use taffy::CoreStyle;
mod coordinates;
mod paint_space;
mod paint_view;
mod scroll;
mod sticky;

use coordinates::{BoxPlacement, resolve_coordinate_spaces};
pub(crate) use paint_space::PaintSpace;
pub(crate) use paint_view::PaintProjection;
use paint_view::{BoxPaintMetadata, InlineSvgPaint, PaintMetadata};
use scroll::clamp_scroll_offset;
pub(crate) use scroll::{ScrollProjection, ScrollTranslation};

use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    num::NonZeroU32,
    time::Instant,
};

use taffy::ResolveOrZero;

use crate::layout_tree::{
    CssSizing, CssSizingBox, LayoutCoordinateSpace, LayoutScrollbarControls, PublishedSvgLayouts,
};
use crate::overflow::{OverflowProjection, inset_rect, offset_rect, outset_rect};
use crate::stacking::{PaintOrderEvent, build_paint_order};
use crate::style::ResolvedLayoutTransform;
use crate::{
    FrozenCoordinateSpace, FrozenLayoutBox, FrozenLayoutTree, LayoutAnonymousReason,
    LayoutBoxGeometry, LayoutBoxId, LayoutClipChainId, LayoutClipKind, LayoutClipNode,
    LayoutCoordinateSpaceId, LayoutError, LayoutFlushReason, LayoutFragment,
    LayoutFragmentBoxModel, LayoutFragmentId, LayoutFragmentKind, LayoutOutputBoxId,
    LayoutPassMetrics, LayoutPassResult, LayoutPoint, LayoutRect, LayoutScrollExtent,
    LayoutScrollbarAxis, LayoutScrollbarGeometry, LayoutSize, LayoutTransform2D, LayoutViewport,
    LayoutWorld, PaintCaptureRequest, PaintDiagnostic, PaintDiagnosticSeverity, PaintPixelGrid,
    PaintSnapshot, RetainedLayoutWorld,
};

pub(crate) struct LayoutPassPhaseMetrics {
    pub(crate) box_tree_elapsed: std::time::Duration,
    pub(crate) list_marker_elapsed: std::time::Duration,
    pub(crate) form_control_elapsed: std::time::Duration,
    pub(crate) inline_preparation_elapsed: std::time::Duration,
    pub(crate) numeric_layout_elapsed: std::time::Duration,
    pub(crate) numeric_first_pass_elapsed: std::time::Duration,
    pub(crate) numeric_followup_passes_elapsed: std::time::Duration,
    pub(crate) overflow_detection_elapsed: std::time::Duration,

    pub(crate) numeric_layout_pass_count: usize,
    pub(crate) subtree_layout_root_count: usize,
    pub(crate) retained_box_count: usize,
    pub(crate) pruned_source_count: usize,
    pub(crate) retained_numeric_layout_hits: usize,
    pub(crate) retained_numeric_tree: bool,
    pub(crate) reused_inline_contexts: usize,
    pub(crate) reused_overflow_projection: bool,
}

pub(crate) fn finish_layout_pass<N, S, F>(
    mut world: LayoutWorld<N>,
    source: &S,
    viewport: LayoutViewport,
    reason: LayoutFlushReason,
    started: Instant,
    paint_capture: Option<PaintCaptureRequest>,
    paint_cull_rect: Option<LayoutRect>,
    retain_scroll_projection: bool,
    retain_screen_paint: bool,
    retain_published_paint: bool,
    retain_layout_world: bool,
    published_svg_layouts: Option<Box<PublishedSvgLayouts<N>>>,
    svg: crate::InlineSvgConsumers<'_, N>,
    mut embedded_viewports: HashMap<LayoutBoxId, (N, LayoutViewport)>,
    frames: &mut F,
    overflow_projection: Option<OverflowProjection>,
    print_breaks: Option<Box<crate::PrintBreaks>>,
    phase_metrics: LayoutPassPhaseMetrics,
) -> Result<LayoutPassResult<N>, LayoutError>
where
    N: Copy + Debug + Eq + Hash,
    S: crate::LayoutSource<NodeId = N>,
    F: crate::EmbeddedFrameRenderer<N>,
{
    let projection_started = Instant::now();
    // Reuse the overflow geometry refreshed by a retained numeric pass.
    let overflow = overflow_projection.unwrap_or_else(|| OverflowProjection::new(&world, viewport));
    let mut projection = OutputProjection::new(&world, viewport);
    projection.build_local_box_geometry(&overflow);
    projection.build_scroll_extents(&overflow);
    let scroll_projection =
        projection.build_coordinate_spaces(paint_capture.is_some(), retain_scroll_projection)?;
    projection.build_fragments();
    projection.assign_clip_and_paint_order();

    let content_size = projection.document_content_size();
    let mut embedded_frames = HashMap::new();
    let mut embedded_frame_elapsed = std::time::Duration::ZERO;
    let mut paint_projection_metrics = crate::paint::PaintProjectionMetrics::default();
    let mut paint_snapshot = if let Some(request) = paint_capture {
        let capture = request.resolve(viewport, projection.viewport_scroll, content_size)?;
        let css_images = |url: &str| source.css_image_state(url);
        let inline_svg = svg
            .solve
            .zip(svg.paint)
            .map(|(solve, paint)| InlineSvgPaint {
                root: source.root(),
                frozen: published_svg_layouts.as_deref(),
                solve,
                paint,
                retain_world: retain_layout_world,
            });
        let paint_projection =
            PaintProjection::from_layout_pass(&projection, &css_images, inline_svg);
        let mut paint_frame = |id, cull_rect| {
            let Some((source, child_viewport)) = embedded_viewports.remove(&id) else {
                return Ok(None);
            };
            let started = Instant::now();
            let child = frames.render_embedded_frame(
                source,
                child_viewport,
                Some(crate::EmbeddedFramePaintRequest {
                    include_backgrounds: capture.include_backgrounds,
                    cull_rect,
                }),
            )?;
            embedded_frame_elapsed += started.elapsed();
            let mut child = child;
            let paint = child.as_mut().and_then(|child| child.paint.take());
            embedded_frames.insert(id, (source, child_viewport, child));
            Ok(paint)
        };
        let output = crate::paint::project_paint_snapshot(
            &paint_projection,
            capture,
            content_size,
            (reason == LayoutFlushReason::Print)
                .then(|| crate::paint::LinkProjection::new(&paint_projection, source)),
            None,
            paint_cull_rect,
            &mut paint_frame,
        )?;
        paint_projection_metrics = output.metrics;
        Some(output.snapshot)
    } else {
        None
    };

    // A clipped frame still publishes its geometry and resource discovery.
    let frames_started = Instant::now();
    for (id, (source, viewport)) in embedded_viewports {
        let child = frames.render_embedded_frame(source, viewport, None)?;
        embedded_frames.insert(id, (source, viewport, child));
    }
    embedded_frame_elapsed += frames_started.elapsed();
    let mut css_image_references = world.css_image_references.clone();
    for child in embedded_frames
        .values_mut()
        .filter_map(|(_, _, child)| child.as_mut())
    {
        css_image_references.append(&mut child.css_image_references);
    }
    let mut diagnostics = paint_snapshot
        .as_ref()
        .map(|snapshot| snapshot.diagnostics.clone())
        .unwrap_or_default();
    for diagnostic in &projection.diagnostics {
        if !diagnostics.contains(diagnostic) {
            diagnostics.push(diagnostic.clone());
        }
    }
    if let Some(snapshot) = paint_snapshot.as_mut() {
        snapshot.content_size = content_size;
        for diagnostic in &projection.diagnostics {
            if !snapshot.diagnostics.contains(diagnostic) {
                snapshot.push_diagnostic(diagnostic.clone());
            }
        }
    }
    let metrics = LayoutPassMetrics {
        reason,
        elapsed: started.elapsed(),
        box_tree_elapsed: phase_metrics.box_tree_elapsed,
        list_marker_elapsed: phase_metrics.list_marker_elapsed,
        form_control_elapsed: phase_metrics.form_control_elapsed,
        inline_preparation_elapsed: phase_metrics.inline_preparation_elapsed,
        numeric_layout_elapsed: phase_metrics.numeric_layout_elapsed,
        numeric_first_pass_elapsed: phase_metrics.numeric_first_pass_elapsed,
        numeric_followup_passes_elapsed: phase_metrics.numeric_followup_passes_elapsed,
        overflow_detection_elapsed: phase_metrics.overflow_detection_elapsed,

        embedded_frame_elapsed,
        projection_elapsed: projection_started
            .elapsed()
            .saturating_sub(embedded_frame_elapsed),
        numeric_layout_pass_count: phase_metrics.numeric_layout_pass_count,
        subtree_layout_root_count: phase_metrics.subtree_layout_root_count,
        box_count: projection.boxes.len(),
        retained_box_count: phase_metrics.retained_box_count,
        pruned_source_count: phase_metrics.pruned_source_count,
        retained_embedded_box_count: embedded_frames
            .values()
            .filter_map(|(_, _, snapshot)| snapshot.as_ref())
            .map(|snapshot| snapshot.retained_box_count)
            .sum(),
        retained_numeric_layout_hits: phase_metrics.retained_numeric_layout_hits,
        retained_numeric_tree: phase_metrics.retained_numeric_tree,
        reused_inline_contexts: phase_metrics.reused_inline_contexts,
        reused_overflow_projection: phase_metrics.reused_overflow_projection,
        fragment_count: projection.fragments.len(),
        paint_event_count: paint_projection_metrics.event_count,
        paint_culled_event_count: paint_projection_metrics.culled_event_count,
        paint_text_line_count: paint_projection_metrics.text_line_count,
        paint_culled_text_line_count: paint_projection_metrics.culled_text_line_count,
        paint_operation_count: paint_snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.fragments.len()),
        fallback_count: diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == PaintDiagnosticSeverity::Warning)
            .count(),
    };
    let mut embedded_frames: Vec<_> = embedded_frames
        .into_iter()
        .map(|(id, (source, viewport, _))| crate::FrozenEmbeddedFrame {
            source,
            viewport,
            parent_box: world.output_id(id),
        })
        .collect();
    embedded_frames.sort_unstable_by_key(|frame| frame.parent_box);
    let reusable_layout = retain_layout_world && crate::builder::can_retain_root(&world);
    let reuse_published_paint = retain_published_paint && reusable_layout;
    let paint = (retain_screen_paint || reuse_published_paint).then(|| {
        Box::new(RetainedPaintData {
            paint_metadata: std::mem::take(&mut projection.paint_metadata),
            diagnostics: projection.diagnostics.clone(),
            retains_resources: retain_screen_paint,
        })
    });
    let mut tree = projection.into_frozen_tree(
        source.root(),
        content_size,
        embedded_frames,
        scroll_projection,
    );
    tree.install_svg_layouts(published_svg_layouts);
    let retained_layout = (reusable_layout || retain_screen_paint).then(|| {
        world.native_grid_details = HashMap::new();
        if let Some(boundaries) = &mut world.relayout_boundaries {
            boundaries.accept(source, &world.boxes);
        }
        if !reusable_layout
            || world
                .relayout_boundaries
                .as_ref()
                .is_none_or(|layouts| layouts.is_empty())
        {
            world.grid_layout_outputs = HashMap::new();
        }
        if !reusable_layout || world.numeric_tree.is_none() {
            world.table_structures = HashMap::new();
        }
        if !reusable_layout {
            world.release_numeric_cache_storage();
        } else if let Some(tree) = &mut world.numeric_tree {
            tree.overflow = Some(Box::new(overflow));
        }
        let paint = if retain_screen_paint {
            // Replaced images with live inputs are sampled during paint.
            // Inline SVG scenes belong to the boxes that measured their viewports.
            for layout_box in world.boxes.values_mut() {
                if layout_box.has_live_replaced_image() {
                    layout_box.release_pass_local_replaced_image();
                }
            }
            paint
        } else if world.release_paint_storage(reuse_published_paint) {
            paint
        } else {
            None
        };
        Box::new(RetainedLayoutWorld {
            world,
            viewport,
            reusable_layout,
            paint,
        })
    });
    Ok(LayoutPassResult::new(
        tree,
        diagnostics,
        metrics,
        paint_snapshot,
        print_breaks,
        css_image_references,
        retained_layout,
    ))
}

/// Scrollable document paint and a viewport-relative suffix in paint order.
pub struct ScreenPaintRecordings {
    pub document: PaintSnapshot,
    pub viewport: Option<PaintSnapshot>,
}

/// Additional inputs for painting one published screen layout.
pub(crate) struct RetainedPaintData {
    diagnostics: Vec<PaintDiagnostic>,
    paint_metadata: PaintMetadata,
    retains_resources: bool,
}

impl RetainedPaintData {
    pub(crate) fn retains_resources(&self) -> bool {
        self.retains_resources
    }
}

impl<N: Copy + Debug + Eq + Hash> RetainedLayoutWorld<N> {
    pub fn clear_inline_svg_layouts(&mut self) {
        self.world.inline_svg_layouts.get_mut().clear();
    }

    /// Resolve a deferred SVG query through the same measured box used by paint.
    pub fn resolve_inline_svg_input(
        &self,
        root: N,
        solve: impl FnOnce(
            &crate::ResolvedLayoutStyle,
            crate::LayoutSize,
            crate::InlineSvgSolveOptions<'_, N>,
        ) -> Option<std::sync::Arc<crate::SvgLayoutResult<N>>>,
    ) -> Option<std::sync::Arc<crate::SvgLayoutResult<N>>> {
        let id = self.world.source_box(root)?;
        let layout_box = &self.world.boxes[id];
        let size = crate::pass::svg_viewport_size(layout_box);
        self.world
            .inline_svg_layouts
            .borrow_mut()
            .update(id, size, |layout| {
                layout.resolve(self.reusable_layout, |options| {
                    solve(&layout_box.style, size, options)
                })
            })
    }

    pub fn bind_inline_svg_layout(
        &mut self,
        root: N,
        input: Option<&std::sync::Arc<crate::SvgLayoutResult<N>>>,
    ) {
        let Some(id) = self.world.source_box(root) else {
            return;
        };
        let Some(input) = input else {
            self.world.inline_svg_layouts.get_mut().remove(id);
            return;
        };
        let size = crate::pass::svg_viewport_size(&self.world.boxes[id]);
        self.world
            .inline_svg_layouts
            .get_mut()
            .update(id, size, |layout| {
                if layout
                    .input
                    .as_ref()
                    .is_none_or(|current| !std::sync::Arc::ptr_eq(current, input))
                {
                    layout.input = Some(input.clone());
                    layout.image = None;
                }
            });
    }

    pub fn prune_inline_svg_layouts(&mut self, publication: &FrozenLayoutTree<N>) {
        self.world.inline_svg_layouts.get_mut().retain(|id, _| {
            self.world
                .boxes
                .get(id)
                .and_then(|item| item.source())
                .is_some_and(|source| publication.svg_layout_result(source).is_some())
        });
    }

    /// Apply canonical REPAINT damage while retaining the published geometry.
    /// Prepare all replacements before changing the world, so an unsupported
    /// box or brush can fall back to the regular pass.
    pub fn update_repaint_styles(
        &mut self,
        styles: Vec<(N, style::servo_arc::Arc<style::properties::ComputedValues>)>,
    ) -> bool {
        self.update_published_styles(styles, |_| Some(())).is_some()
    }

    /// Refresh coordinates, overflow, clips, and paint order over the same
    /// numeric layout. Fall back when the box would change its layout role.
    pub fn project_screen_styles(
        &mut self,
        old: &FrozenLayoutTree<N>,
        styles: Vec<(N, style::servo_arc::Arc<style::properties::ComputedValues>)>,
        scroll_offset: impl Fn(N) -> LayoutPoint,
    ) -> Option<FrozenLayoutTree<N>> {
        if old.viewport != self.viewport
            || old.boxes.len() != self.world.boxes.len()
            || old.embedded_frames().next().is_some()
        {
            return None;
        }
        let include_paint = self.paint.is_some();
        let viewport = self.viewport;
        let (tree, diagnostics, metadata) = self.update_published_styles(styles, |world| {
            let overflow = OverflowProjection::new(world, viewport);
            let mut projection = OutputProjection::new(world, viewport);
            projection.build_local_box_geometry(&overflow);
            projection.build_scroll_extents(&overflow);
            let scroll = projection.build_coordinate_spaces(false, true).ok()?;
            projection.build_fragments();
            projection.assign_clip_and_paint_order();
            let size = projection.document_content_size();
            let metadata = include_paint.then(|| std::mem::take(&mut projection.paint_metadata));
            let diagnostics = include_paint.then(|| projection.diagnostics.clone());
            let mut tree = projection.into_frozen_tree(old.source_root(), size, Vec::new(), scroll);
            let mut svg = old.published_svg_layouts.clone();
            for layout in svg.iter_mut().flat_map(|svg| &mut svg.layouts) {
                let viewport = &mut layout.viewport;
                viewport.geometry_projected = false;
                viewport.clips_overflow = !world.boxes[viewport.owner.index()]
                    .style
                    .overflow_is_visible_along_both_axes();
            }
            tree.install_svg_layouts(svg);
            // These track sizes came from the numeric layout being reused.
            for (current, previous) in tree.boxes.iter_mut().zip(&old.boxes) {
                current
                    .resolved_grid_tracks
                    .clone_from(&previous.resolved_grid_tracks);
            }
            tree.refresh_scroll_projection(scroll_offset).ok()?;
            tree.validate_retention_budget().ok()?;
            Some((tree, diagnostics, metadata))
        })?;
        if let Some(paint) = &mut self.paint {
            paint.diagnostics = diagnostics.expect("existing paint diagnostics");
            paint.paint_metadata = metadata.expect("existing paint metadata");
        }
        Some(tree)
    }

    fn update_published_styles<T>(
        &mut self,
        styles: Vec<(N, style::servo_arc::Arc<style::properties::ComputedValues>)>,
        project: impl FnOnce(&LayoutWorld<N>) -> Option<T>,
    ) -> Option<T> {
        let world = &mut self.world;
        let mut replacements = HashMap::new();
        for (source, computed) in styles {
            let &id = world.source_mapping.get(&source)?;
            let old = &world.boxes[id];
            if old.element_semantics.as_ref().is_none_or(|element| {
                element.namespace != crate::LayoutNamespace::Html
                    || element.category != crate::LayoutElementCategory::Generic
            }) || crate::table::is_table_root(old.kind)
                || old.kind.is_internal_table_box()
                || old.kind == crate::LayoutBoxKind::TableCaption
            {
                return None;
            }
            let next = crate::ResolvedLayoutStyle::from_stylo(computed);
            if !old.style.can_repaint_with(&next) {
                return None;
            }
            let containing_role = |style: &crate::ResolvedLayoutStyle| {
                let root = world.is_document_element(id);
                let css_box = old.is_css_box();
                let eligible = old.is_eligible_for_paint_or_layout_containment();
                (
                    style.establishes_positioned_containing_block(root, css_box, eligible),
                    style.establishes_fixed_containing_block(root, css_box, eligible),
                )
            };
            if containing_role(&old.style) != containing_role(&next) {
                return None;
            }
            replacements.insert(id, next);
        }

        let mut brush_updates = Vec::new();
        let mut text_styles = Vec::new();
        for (index, layout_box) in world.boxes.values().enumerate() {
            if layout_box.kind == crate::LayoutBoxKind::Text
                && let Some(parent) = layout_box.structural_parent
                && let Some(style) = replacements.get(&parent)
            {
                text_styles.push((index, crate::ResolvedLayoutStyle::text_leaf_from(style)));
            }
            if layout_box.source.is_none()
                && layout_box.kind != crate::LayoutBoxKind::Text
                && layout_box
                    .owner
                    .and_then(|node| world.source_mapping.get(&node))
                    .is_some_and(|owner| replacements.contains_key(owner))
            {
                return None;
            }
            let Some(inline) = &layout_box.inline_layout else {
                continue;
            };
            let Some(shaped) = inline
                .laid_out
                .as_ref()
                .or(inline.measurement_layout.as_ref())
            else {
                continue;
            };
            let mut brushes = inline
                .repaint_brushes
                .as_deref()
                .unwrap_or_default()
                .to_vec();
            let mut changed = false;
            for (slot, (shaped, parent)) in shaped
                .styles()
                .iter()
                .zip(&inline.style_parents)
                .enumerate()
            {
                let Some(style) = replacements.get(parent) else {
                    continue;
                };
                let original = inline.paint_brush(slot, &shaped.brush);
                let mut current = style.parley_text_style().brush;
                current.paint = original.paint;
                if &current == original {
                    continue;
                }
                let mut colors_only = original.clone();
                colors_only.color = current.color;
                colors_only.decoration.color = current.decoration.color;
                if colors_only != current || inline.selection.is_some() {
                    return None;
                }
                match brushes.binary_search_by_key(&slot, |(index, _)| *index) {
                    Ok(index) => brushes[index].1 = current,
                    Err(index) => brushes.insert(index, (slot, current)),
                }
                changed = true;
            }
            if changed {
                brush_updates.push((index, brushes.into_boxed_slice()));
            }
        }

        for (&id, replacement) in &mut replacements {
            std::mem::swap(&mut world.boxes[id].style, replacement);
        }
        let Some(result) = project(world) else {
            for (id, original) in replacements {
                world.boxes[id].style = original;
            }
            return None;
        };
        for (id, _previous) in replacements {
            world.clear_layout_caches(id);
            if let Some(numeric) = &mut world.inline_numeric_reuse {
                numeric.discard_owner(id);
            }
        }
        for (index, replacement) in text_styles {
            world.boxes[index].style = replacement;
        }
        for (index, brushes) in brush_updates {
            world.boxes[index]
                .inline_layout
                .as_mut()
                .expect("validated inline context")
                .repaint_brushes = Some(brushes);
        }
        Some(result)
    }

    /// Records document-space paint when root scroll can be separated from
    /// the visual viewport. Effects that cross the split use viewport capture.
    pub fn paint_document_scroll_recording(
        &self,
        tree: &FrozenLayoutTree<N>,
        interest: LayoutRect,
        base_background_color: crate::PaintColor,
        css_images: &dyn Fn(N, &str) -> crate::LayoutCssImageState,
        live_replaced_images: &crate::source::LiveReplacedImageLookup<'_, N>,
        svg_input_lookup: &crate::SvgLayoutLookup<'_, N>,
        svg_image_lookup: &crate::InlineSvgImageLookup<'_, N>,
    ) -> Result<Option<ScreenPaintRecordings>, LayoutError> {
        let world = &self.world;
        let (_, canvas_box) =
            crate::paint::canvas_background(world, world.root, base_background_color);
        let unsupported = if tree.embedded_frames().next().is_some() {
            Some("embedded-frame")
        } else if world
            .boxes
            .values()
            .any(|layout_box| layout_box.style.position() == crate::LayoutPosition::Sticky)
        {
            Some("sticky")
        } else if canvas_box.is_some_and(|id| {
            world.boxes[id]
                .style
                .stylo_computed_values()
                .is_some_and(|computed| {
                    computed
                        .get_background()
                        .background_image
                        .0
                        .iter()
                        .any(|image| {
                            !matches!(image, style::values::generics::image::GenericImage::None)
                        })
                })
        }) {
            Some("canvas-image")
        } else {
            tree.scrollbar_controls(world.output_id(world.root))
                .is_some()
                .then_some("root-scrollbar")
        };
        if let Some(reason) = unsupported {
            if moli_trace::cpu_profile_enabled() {
                tracing::info!(
                    target: "moli_cpu_profile", stage = "retained_document_rejected", reason,
                );
            }
            return Ok(None);
        }
        let capture = PaintCaptureRequest {
            base_background_color,
            ..PaintCaptureRequest::full_document()
        };
        let result = self
            .paint_at_root_scroll(
                tree,
                capture,
                LayoutPoint::ZERO,
                Some(interest),
                None,
                css_images,
                live_replaced_images,
                svg_input_lookup,
                svg_image_lookup,
                &mut |_, _, _| Ok(None),
            )?
            .into_recordings();
        if result.is_none() && moli_trace::cpu_profile_enabled() {
            tracing::info!(
                target: "moli_cpu_profile", stage = "retained_document_rejected", reason = "paint-order",
            );
        }
        Ok(result)
    }

    /// Projects the viewport of the paired tree, using its latest scroll offsets.
    pub fn paint(
        &self,
        tree: &FrozenLayoutTree<N>,
        request: PaintCaptureRequest,
        cull_rect: Option<LayoutRect>,
        css_images: &dyn Fn(N, &str) -> crate::LayoutCssImageState,
        live_replaced_images: &crate::source::LiveReplacedImageLookup<'_, N>,
        svg_input_lookup: &crate::SvgLayoutLookup<'_, N>,
        svg_image_lookup: &crate::InlineSvgImageLookup<'_, N>,
        paint_embedded_frame: &mut dyn FnMut(
            &crate::FrozenEmbeddedFrame<N>,
            PaintCaptureRequest,
            Option<LayoutRect>,
        ) -> Result<Option<PaintSnapshot>, LayoutError>,
    ) -> Result<PaintSnapshot, LayoutError> {
        self.paint_at_root_scroll(
            tree,
            request,
            tree.viewport_scroll,
            None,
            cull_rect,
            css_images,
            live_replaced_images,
            svg_input_lookup,
            svg_image_lookup,
            paint_embedded_frame,
        )
        .map(|result| result.snapshot)
    }

    fn paint_at_root_scroll(
        &self,
        tree: &FrozenLayoutTree<N>,
        request: PaintCaptureRequest,
        root_scroll: LayoutPoint,
        interest: Option<LayoutRect>,
        cull_rect: Option<LayoutRect>,
        css_images: &dyn Fn(N, &str) -> crate::LayoutCssImageState,
        live_replaced_images: &crate::source::LiveReplacedImageLookup<'_, N>,
        svg_input_lookup: &crate::SvgLayoutLookup<'_, N>,
        svg_image_lookup: &crate::InlineSvgImageLookup<'_, N>,
        paint_embedded_frame: &mut dyn FnMut(
            &crate::FrozenEmbeddedFrame<N>,
            PaintCaptureRequest,
            Option<LayoutRect>,
        ) -> Result<Option<PaintSnapshot>, LayoutError>,
    ) -> Result<crate::paint::PaintProjectionResult, LayoutError> {
        let paint = self
            .paint
            .as_deref()
            .ok_or(LayoutError::PaintProjectionNotRequested)?;
        let scroll = tree.scroll_projection.as_deref().ok_or_else(|| {
            LayoutError::source_contract("screen paint", "missing published box placements")
        })?;
        let world = &self.world;
        if tree.viewport != self.viewport || tree.boxes.len() != world.boxes.len() {
            return Err(LayoutError::source_contract(
                "screen paint",
                "paint inputs and published box placements differ",
            ));
        }
        let root = world.output_id(world.root);
        let mut viewport_anchored = interest.map(|_| vec![false; tree.boxes.len() + 1]);
        let coordinates = resolve_coordinate_spaces(
            root,
            root_scroll,
            tree.boxes.len(),
            Some(PaintPixelGrid::new(tree.viewport.device_pixel_ratio)),
            |index| Ok(scroll.placement(index)),
            |id| {
                let extent = &tree.boxes[id.index()].scroll_extent;
                extent.is_scroll_container.then_some(if id == root {
                    root_scroll
                } else {
                    extent.applied_offset
                })
            },
            |index, parent| {
                if let Some(anchored) = &mut viewport_anchored {
                    anchored[index + 1] = parent.map_or_else(
                        || scroll.placement(index).0.fixed,
                        |parent| anchored[parent.index() + 1],
                    );
                }
            },
        )?;
        let document_images = |url: &str| css_images(tree.source_root(), url);
        let projection = PaintProjection::from_publication(
            world,
            paint,
            tree,
            scroll,
            &coordinates.paint_spaces,
            &document_images,
            live_replaced_images,
            InlineSvgPaint {
                root: tree.source_root(),
                frozen: tree.published_svg_layouts.as_deref(),
                solve: svg_input_lookup,
                paint: svg_image_lookup,
                retain_world: self.reusable_layout,
            },
        );

        let mut frames = HashMap::new();
        for frame in tree.embedded_frames() {
            if frame.viewport.css_width == 0 || frame.viewport.css_height == 0 {
                continue;
            }
            frames.insert(world.boxes.id_at(frame.parent_box.index()), frame);
        }
        let child_request = PaintCaptureRequest {
            include_backgrounds: request.include_backgrounds,
            base_background_color: crate::PaintColor::TRANSPARENT,
            ..PaintCaptureRequest::viewport()
        };
        let mut paint_frame = |id, child_cull_rect| {
            let Some(frame) = frames.remove(&id) else {
                return Ok(None);
            };
            paint_embedded_frame(frame, child_request, child_cull_rect)
        };

        let mut capture = request.resolve(tree.viewport, root_scroll, tree.content_size)?;
        // Both readback paths use the same clip around the document paint.
        capture.clip_to_viewport |= interest.is_some();
        crate::paint::project_paint_snapshot(
            &projection,
            capture,
            tree.content_size,
            None,
            interest.zip(viewport_anchored.as_deref()),
            cull_rect,
            &mut paint_frame,
        )
    }
}

struct OutputProjection<'a, N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub(crate) world: &'a LayoutWorld<N>,
    pub(crate) viewport: LayoutViewport,
    viewport_scroll: LayoutPoint,
    pub(crate) boxes: Vec<LayoutBoxGeometry>,
    box_sources: Vec<Option<N>>,
    principal_sources: Vec<Option<N>>,
    hit_sources: Vec<Option<N>>,
    pub(crate) fragments: Vec<LayoutFragment>,
    inline_box_models: Vec<LayoutFragmentBoxModel>,
    scroll_proxy_links: Vec<(N, LayoutOutputBoxId)>,
    pub(crate) scroll_extents: Vec<LayoutScrollExtent>,
    scrollbar_controls: Vec<LayoutScrollbarControls>,
    coordinate_spaces: Vec<LayoutCoordinateSpace>,
    // Paint rounds property translation at transform boundaries. Keep these
    // mappings only when producing a paint snapshot.
    paint_spaces: Vec<PaintSpace>,
    pub(crate) clip_chain: Vec<LayoutClipNode>,
    paint_order_count: usize,
    pub(crate) diagnostics: Vec<PaintDiagnostic>,
    resolved_transforms: Vec<ResolvedLayoutTransform>,
    scrollable_overflow: Vec<LayoutRect>,
    paint_metadata: PaintMetadata,
}

impl<'a, N> OutputProjection<'a, N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn new(world: &'a LayoutWorld<N>, viewport: LayoutViewport) -> Self {
        let count = world.boxes.len();
        let mut principal_sources = vec![None; count];
        for (source, box_id) in &world.source_mapping {
            principal_sources[world.boxes.index_of(box_id)] = Some(*source);
        }
        let scroll_proxy_links = world
            .display_contents_mapping
            .iter()
            .flat_map(|(source, boxes)| {
                boxes.iter().map(|box_id| {
                    (
                        *source,
                        LayoutOutputBoxId::from_index(world.boxes.index_of(box_id)),
                    )
                })
            })
            .collect();
        Self {
            world,
            viewport,
            viewport_scroll: LayoutPoint::ZERO,
            boxes: Vec::with_capacity(count),
            box_sources: Vec::with_capacity(count),
            principal_sources,
            hit_sources: Vec::with_capacity(count),
            fragments: Vec::new(),
            inline_box_models: Vec::new(),
            scroll_proxy_links,
            scroll_extents: Vec::with_capacity(count),
            scrollbar_controls: Vec::new(),
            coordinate_spaces: Vec::new(),
            paint_spaces: Vec::new(),
            clip_chain: Vec::new(),
            paint_order_count: 0,
            diagnostics: Vec::new(),
            resolved_transforms: vec![ResolvedLayoutTransform::IDENTITY; count],
            scrollable_overflow: vec![LayoutRect::ZERO; count],
            paint_metadata: PaintMetadata {
                boxes: (0..count).map(|_| BoxPaintMetadata::default()).collect(),
                events: Vec::new(),
            },
        }
    }

    fn scrollbar_control_thickness(&self, id: LayoutBoxId) -> f32 {
        if self.world.environment.scrollbars_hidden {
            return 0.0;
        }
        if id == self.world.root {
            self.world
                .viewport_scroll_policy
                .scrollbar_control_thickness()
        } else if self.world.is_viewport_defining_body(id) {
            0.0
        } else {
            self.world.boxes[id].style.scrollbar_control_thickness()
        }
    }

    fn places_vertical_scrollbar_on_left(&self, id: LayoutBoxId) -> bool {
        id != self.world.root
            && !self.world.is_viewport_defining_body(id)
            && self.world.boxes[id]
                .style
                .places_vertical_scrollbar_on_left()
    }

    fn allows_user_scroll(&self, id: LayoutBoxId, axis: LayoutScrollbarAxis) -> bool {
        if id == self.world.root {
            self.world.viewport_scroll_policy.allows_user_scroll(axis)
        } else {
            match axis {
                LayoutScrollbarAxis::Horizontal => {
                    self.world.boxes[id].style.allows_user_scroll_x()
                }
                LayoutScrollbarAxis::Vertical => self.world.boxes[id].style.allows_user_scroll_y(),
            }
        }
    }

    fn clips_overflow(&self, id: LayoutBoxId) -> bool {
        if id == self.world.root {
            self.world.viewport_scroll_policy.clips_overflow()
        } else if self.world.is_viewport_defining_body(id) {
            false
        } else {
            self.world.boxes[id].style.clips_overflow()
        }
    }

    fn has_scrollbar(&self, id: LayoutBoxId, axis: LayoutScrollbarAxis, overflowing: bool) -> bool {
        if self.world.environment.scrollbars_hidden {
            return false;
        }
        if id == self.world.root {
            self.world
                .viewport_scroll_policy
                .has_scrollbar(axis, overflowing)
        } else {
            self.world.boxes[id].style.has_scrollbar(axis, overflowing)
        }
    }

    fn scrollbar_colors(&self, id: LayoutBoxId) -> Option<crate::LayoutScrollbarColors> {
        if id == self.world.root {
            self.world.viewport_scroll_policy.scrollbar_colors()
        } else if self.world.is_viewport_defining_body(id) {
            None
        } else {
            self.world.boxes[id].style.scrollbar_colors()
        }
    }

    fn build_local_box_geometry(&mut self, overflow: &OverflowProjection) {
        assert_eq!(overflow.len(), self.world.boxes.len());
        let layout_origins = self.world.global_layout_origins();
        for (index, layout_box) in self.world.boxes.values().enumerate() {
            for diagnostic in layout_box.capability_diagnostics() {
                self.diagnostics.push(PaintDiagnostic::new(
                    diagnostic.code(),
                    format!(
                        "{} uses a conservative layout/paint fallback for {}",
                        layout_box.source_label,
                        diagnostic.code()
                    ),
                    PaintDiagnosticSeverity::Warning,
                ));
            }
            let id = LayoutOutputBoxId::from_index(index);
            let (geometry, scrollable_overflow) = overflow.geometry_and_overflow(index);
            let resolved = geometry.resolved_transform;
            self.resolved_transforms[index] = resolved;
            if resolved.has_unsupported_3d {
                self.diagnostics.push(PaintDiagnostic::new(
                    "transform-3d-geometry-fallback",
                    format!(
                        "{} contains a 3D transform or perspective that cannot be represented by the Phase 5 2D coordinate space",
                        layout_box.source_label
                    ),
                    PaintDiagnosticSeverity::Warning,
                ));
            }
            self.scrollable_overflow[index] = scrollable_overflow;
            let source = match layout_box.anonymous_reason {
                Some(LayoutAnonymousReason::InlineSplitContinuation) => layout_box.owner,
                _ => layout_box.source,
            };
            self.box_sources.push(source);
            self.hit_sources.push(layout_box.source.or_else(|| {
                (layout_box.pseudo.is_some()
                    || layout_box.anonymous_reason
                        == Some(LayoutAnonymousReason::InlineSplitContinuation))
                .then_some(layout_box.owner)
                .flatten()
            }));
            let semantics = layout_box.element_semantics();
            self.boxes.push(LayoutBoxGeometry {
                id,
                effective_zoom: layout_box.style.effective_zoom(),
                structural_parent: layout_box
                    .structural_parent
                    .map(|parent| LayoutOutputBoxId::from_index(self.world.boxes.index_of(parent))),
                parent: layout_box
                    .parent
                    .map(|parent| LayoutOutputBoxId::from_index(self.world.boxes.index_of(parent))),
                layout_parent: layout_box
                    .layout_parent
                    .map(|parent| LayoutOutputBoxId::from_index(self.world.boxes.index_of(parent))),
                position: layout_box.style.position(),
                coordinate_space: LayoutCoordinateSpaceId::from_index(index + 1),
                clip_chain: None,
                content_box: geometry.content_box,
                padding_box: geometry.padding_box,
                border_box: geometry.border_box,
                margin_box: geometry.margin_box,
                fragments: Vec::new(),
                layout_origin_in_document: layout_origins[index],
                is_body_element: semantics.is_some_and(|element| element.is_html_element("body")),
                is_table_offset_parent: semantics.is_some_and(|element| {
                    element.is_html_element("table")
                        || element.is_html_element("td")
                        || element.is_html_element("th")
                }),
                establishes_positioned_containing_block: self
                    .world
                    .establishes_positioned_containing_block(self.world.boxes.id_at(index)),
                establishes_fixed_containing_block: self
                    .world
                    .establishes_fixed_containing_block(self.world.boxes.id_at(index)),
                visible: layout_box.style.is_visible(),
                pointer_events: layout_box.style.accepts_pointer_events(),
            });
        }
    }

    fn build_scroll_extents(&mut self, overflow_projection: &OverflowProjection) {
        for (index, id) in self.world.boxes.keys().enumerate() {
            let (geometry, overflow) = overflow_projection.geometry_and_overflow(index);
            let is_root = id == self.world.root;
            let scrollbar_thickness = self.scrollbar_control_thickness(id);
            let vertical_scrollbar_on_left = self.places_vertical_scrollbar_on_left(id);
            let layout_scrollport = geometry.local_scrollport;
            let mut scrollport = layout_scrollport;
            let reversed = self.world.boxes[index].style.reversed_scroll_axes();
            let mut scroll_size = overflow_projection.scroll_size(index, reversed);
            if is_root {
                // Overflow is measured in the CSS layout. The mobile frame
                // can scroll over that layout even when its contents fit it.
                if let Some((width, height)) = self.viewport.mobile_frame_size() {
                    scrollport.width = width as f32;
                    scrollport.height = height as f32;
                    scroll_size.width = scroll_size.width.max(scrollport.width);
                    scroll_size.height = scroll_size.height.max(scrollport.height);
                }
            }
            let horizontal_range = (scroll_size.width - scrollport.width).max(0.0);
            let vertical_range = (scroll_size.height - scrollport.height).max(0.0);
            let is_scroll_container = self.world.establishes_scroll_container(id);
            let requested = self.world.boxes[index].scroll_offset;
            let (minimum_offset, maximum_offset) = if is_scroll_container {
                // A reversed axis can still pan toward the far edge of the
                // CSS viewport when the mobile frame is smaller.
                let maximum = LayoutPoint::new(
                    if reversed.x {
                        (layout_scrollport.width - scrollport.width).max(0.0)
                    } else {
                        horizontal_range
                    },
                    if reversed.y {
                        (layout_scrollport.height - scrollport.height).max(0.0)
                    } else {
                        vertical_range
                    },
                );
                (
                    LayoutPoint::new(maximum.x - horizontal_range, maximum.y - vertical_range),
                    maximum,
                )
            } else {
                (LayoutPoint::ZERO, LayoutPoint::ZERO)
            };
            let applied = if is_scroll_container {
                clamp_scroll_offset(requested, minimum_offset, maximum_offset)
            } else {
                LayoutPoint::ZERO
            };
            let show_horizontal = is_scroll_container
                && self.has_scrollbar(
                    id,
                    LayoutScrollbarAxis::Horizontal,
                    horizontal_range > f32::EPSILON,
                );
            let show_vertical = is_scroll_container
                && self.has_scrollbar(
                    id,
                    LayoutScrollbarAxis::Vertical,
                    vertical_range > f32::EPSILON,
                );
            let horizontal_height = if show_horizontal {
                scrollbar_thickness.min(scrollport.height)
            } else {
                0.0
            };
            let vertical_width = if show_vertical {
                scrollbar_thickness.min(scrollport.width)
            } else {
                0.0
            };
            let horizontal_width = scrollport.width - vertical_width;
            let vertical_height = scrollport.height - horizontal_height;
            let horizontal_scrollbar =
                (horizontal_width > 0.0 && horizontal_height > 0.0).then(|| {
                    let x = scrollport.x
                        + if vertical_scrollbar_on_left {
                            vertical_width
                        } else {
                            0.0
                        };
                    let frame = LayoutRect::new(
                        x,
                        scrollport.bottom() - horizontal_height,
                        horizontal_width,
                        horizontal_height,
                    );
                    LayoutScrollbarGeometry::new(
                        LayoutScrollbarAxis::Horizontal,
                        frame,
                        minimum_offset.x,
                        maximum_offset.x,
                        applied.x,
                        scrollport.width,
                        scroll_size.width,
                    )
                });
            let vertical_scrollbar = (vertical_width > 0.0 && vertical_height > 0.0).then(|| {
                let x = if vertical_scrollbar_on_left {
                    scrollport.x
                } else {
                    scrollport.right() - vertical_width
                };
                let frame = LayoutRect::new(x, scrollport.y, vertical_width, vertical_height);
                LayoutScrollbarGeometry::new(
                    LayoutScrollbarAxis::Vertical,
                    frame,
                    minimum_offset.y,
                    maximum_offset.y,
                    applied.y,
                    scrollport.height,
                    scroll_size.height,
                )
            });
            let scrollbar_controls =
                if horizontal_scrollbar.is_some() || vertical_scrollbar.is_some() {
                    let slot = u32::try_from(self.scrollbar_controls.len() + 1)
                        .expect("one layout tree exceeded the scrollbar control limit");
                    self.scrollbar_controls.push(LayoutScrollbarControls {
                        owner: LayoutOutputBoxId::from_index(index),
                        paint_order: None,
                        clip_chain: None,
                        horizontal_scrollbar,
                        vertical_scrollbar,
                        scrollbar_colors: self.scrollbar_colors(id).unwrap_or_default(),
                    });
                    NonZeroU32::new(slot)
                } else {
                    None
                };
            self.scroll_extents.push(LayoutScrollExtent {
                scrollport,
                scrollable_overflow: overflow,
                scroll_size,
                applied_offset: applied,
                minimum_offset,
                maximum_offset,
                is_scroll_container,
                allows_user_scroll_x: is_scroll_container
                    && self.allows_user_scroll(id, LayoutScrollbarAxis::Horizontal),
                allows_user_scroll_y: is_scroll_container
                    && self.allows_user_scroll(id, LayoutScrollbarAxis::Vertical),
                allows_scroll_chaining: self.world.boxes[id].style.scroll_chaining_axes(),
                clips_overflow: self.clips_overflow(id),
                scrollbar_controls,
            });
        }
        self.viewport_scroll =
            self.scroll_extents[self.world.boxes.index_of(self.world.root)].applied_offset;
    }

    fn build_coordinate_spaces(
        &mut self,
        paint: bool,
        retain: bool,
    ) -> Result<Option<Box<ScrollProjection<N>>>, LayoutError> {
        let world = self.world;
        let scroll_extents = &self.scroll_extents;
        let placements = |index: usize| {
            let node = &world.boxes[index];
            let location = node.final_layout.location;
            Ok((
                BoxPlacement {
                    parent: node.layout_parent.map(|id| world.output_id(id)),
                    location: LayoutPoint::new(location.x, location.y),
                    transform: self.resolved_transforms[index],
                    fixed: node.style.is_fixed_positioned(),
                },
                sticky::prepare_constraints(index, world, scroll_extents)?,
            ))
        };
        let mut retained = retain
            .then(|| ScrollProjection::new(world, &self.boxes, scroll_extents, placements))
            .transpose()?;
        let paint_grid = paint.then(|| PaintPixelGrid::new(self.viewport.device_pixel_ratio));
        let resolved = if let Some(retained) = &mut retained {
            retained.resolve_initial(world, self.viewport_scroll, scroll_extents, paint_grid)?
        } else {
            resolve_coordinate_spaces(
                world.output_id(world.root),
                self.viewport_scroll,
                world.boxes.len(),
                paint_grid,
                placements,
                |id| {
                    let extent = &scroll_extents[id.index()];
                    extent.is_scroll_container.then_some(extent.applied_offset)
                },
                |_, _| {},
            )?
        };
        for (geometry, offset) in self.boxes.iter_mut().zip(resolved.position_adjustments) {
            geometry.layout_origin_in_document.x += offset.x;
            geometry.layout_origin_in_document.y += offset.y;
        }
        self.coordinate_spaces = resolved.spaces;
        self.paint_spaces = resolved.paint_spaces;
        Ok(retained.map(Box::new))
    }

    fn build_fragments(&mut self) {
        // All fragment counts are known after inline layout. Allocate once so
        // growing the output does not repeatedly move its existing fragments.
        let fragment_count = self
            .world
            .boxes
            .values()
            .map(|layout_box| {
                usize::from(!layout_box.inline_flattened)
                    + layout_box.inline_layout.as_ref().map_or(0, |context| {
                        let fragments = &context.fragments;
                        fragments.lines.len() + fragments.boxes.len() + fragments.text.len()
                    })
            })
            .sum();
        self.fragments.reserve_exact(fragment_count);

        for index in 0..self.world.boxes.len() {
            let layout_box = &self.world.boxes[index];
            let output_box = LayoutOutputBoxId::from_index(index);
            let coordinate_space = LayoutCoordinateSpaceId::from_index(index + 1);
            if !layout_box.inline_flattened {
                let fragment = self.push_fragment(LayoutFragment {
                    id: LayoutFragmentId::from_index(0),
                    kind: LayoutFragmentKind::Box { box_id: output_box },
                    rect: self.boxes[index].border_box,
                    inline_box_model: None,
                    coordinate_space,
                    clip_chain: None,
                    paint_order: None,
                });
                self.paint_metadata.boxes[index].direct_fragment = Some(fragment);
                self.register_box_fragment(index, fragment);
            }

            let Some(context) = layout_box.inline_layout.as_ref() else {
                continue;
            };
            let box_id = self.world.boxes.id_at(index);
            let content_origin = self.world.inline_content_origin(box_id);
            for line in &context.fragments.lines {
                let fragment = self.push_fragment(LayoutFragment {
                    id: LayoutFragmentId::from_index(0),
                    kind: LayoutFragmentKind::Line {
                        owner: output_box,
                        line_index: line.line_index,
                    },
                    rect: offset_rect(line.rect, content_origin),
                    inline_box_model: None,
                    coordinate_space,
                    clip_chain: None,
                    paint_order: None,
                });
                self.boxes[index].fragments.push(fragment);
            }
            let inline_start = self.fragments.len();
            for inline in &context.fragments.boxes {
                let target = self.world.boxes.index_of(inline.box_id);
                let box_model = inline_fragment_box_model(self.world, index, inline);
                self.inline_box_models.push(box_model);
                let inline_box_model = NonZeroU32::new(
                    u32::try_from(self.inline_box_models.len())
                        .expect("one frozen layout tree exceeded the u32 id limit"),
                );
                let fragment = self.push_fragment(LayoutFragment {
                    id: LayoutFragmentId::from_index(0),
                    kind: LayoutFragmentKind::InlineBox {
                        box_id: LayoutOutputBoxId::from_index(target),
                        line_index: inline.line_index,
                        has_start_edge: inline.has_start_edge,
                        has_end_edge: inline.has_end_edge,
                    },
                    rect: box_model.border,
                    inline_box_model,
                    coordinate_space,
                    clip_chain: None,
                    paint_order: None,
                });
                self.register_box_fragment(target, fragment);
            }
            for text in context.fragments.text.iter(&context.source_map) {
                let target = self.world.boxes.index_of(text.box_id);
                let fragment = self.push_fragment(LayoutFragment {
                    id: LayoutFragmentId::from_index(0),
                    kind: LayoutFragmentKind::Text {
                        box_id: LayoutOutputBoxId::from_index(target),
                        line_index: text.line_index,
                        source_utf16_range: text.source_utf16_range.clone(),
                        rtl: text.rtl,
                    },
                    rect: offset_rect(text.rect, content_origin),
                    inline_box_model: None,
                    coordinate_space,
                    clip_chain: None,
                    paint_order: None,
                });
                self.register_box_fragment(target, fragment);
            }
            self.paint_metadata.boxes[index].inline_fragments = inline_start..self.fragments.len();
        }
    }

    fn register_box_fragment(&mut self, box_index: usize, fragment: LayoutFragmentId) {
        self.boxes[box_index].fragments.push(fragment);
    }

    fn push_fragment(&mut self, mut fragment: LayoutFragment) -> LayoutFragmentId {
        let id = LayoutFragmentId::from_index(self.fragments.len());
        fragment.id = id;
        self.fragments.push(fragment);
        id
    }

    fn assign_clip_and_paint_order(&mut self) {
        let viewport_space = LayoutCoordinateSpaceId::from_index(0);
        let viewport_clip = self.push_clip(
            None,
            LayoutClipKind::Viewport,
            viewport_space,
            self.scroll_extents[self.world.boxes.index_of(self.world.root)].scrollport,
        );
        self.assign_box_clip_metadata(
            self.world.root,
            Some(viewport_clip),
            viewport_clip,
            &mut Vec::new(),
        );
        self.paint_metadata.events = build_paint_order(self.world);
        self.place_scrollbar_events();
        let mut text_owners = HashMap::new();
        for event_index in 0..self.paint_metadata.events.len() {
            let event = self.paint_metadata.events[event_index];
            match event {
                PaintOrderEvent::BoxBackground(id) => {
                    let index = self.world.boxes.index_of(id);
                    if let Some(fragment) = self.paint_metadata.boxes[index].direct_fragment {
                        self.assign_fragment_paint_metadata(fragment, self.boxes[index].clip_chain);
                    }
                }
                PaintOrderEvent::InlineContents(id) => {
                    self.assign_owner_paint_metadata(id, false);
                }
                PaintOrderEvent::BoxText(id) => self.assign_owner_paint_metadata(id, true),
                PaintOrderEvent::InlineBox { owner, fragment } => {
                    let metadata = &self.paint_metadata.boxes[self.world.boxes.index_of(owner)];
                    let fragment = self.fragments[metadata.inline_fragments.clone()][fragment].id;
                    self.assign_fragment_paint_metadata(fragment, metadata.content_clip);
                }
                PaintOrderEvent::InlineText { owner, line, item } => {
                    // Index the shaped line and its hit fragments once. Repeated
                    // runs must not scan the paragraph or all its text nodes.
                    let lines = text_owners.entry(owner).or_insert_with(|| {
                        let context = self.world.boxes[owner].inline_layout.as_ref().unwrap();
                        let layout = context.laid_out.as_ref().unwrap();
                        let mut lines = layout
                            .lines()
                            .map(|line| {
                                let ranges = line
                                    .items()
                                    .map(|item| match item {
                                        parley::PositionedLayoutItem::GlyphRun(run) => {
                                            Some(run.run().text_range())
                                        }
                                        parley::PositionedLayoutItem::InlineBox(_) => None,
                                    })
                                    .collect::<Vec<_>>();
                                (ranges, Vec::new())
                            })
                            .collect::<Vec<_>>();
                        let range = self.paint_metadata.boxes[self.world.boxes.index_of(owner)]
                            .inline_fragments
                            .clone();
                        let text_fragments =
                            &self.fragments[range][context.fragments.boxes.len()..];
                        for (index, text) in
                            context.fragments.text.iter(&context.source_map).enumerate()
                        {
                            lines[text.line_index]
                                .1
                                .push((text.output_range.clone(), text_fragments[index].id));
                        }
                        for (_, fragments) in &mut lines {
                            fragments.sort_by_key(|(range, _)| (range.start, range.end));
                        }
                        lines
                    });
                    let (ranges, fragments) = &lines[line];
                    let range = ranges[item].as_ref().unwrap();
                    let start =
                        fragments.partition_point(|(fragment, _)| fragment.end <= range.start);
                    for (_, fragment) in fragments[start..]
                        .iter()
                        .take_while(|(fragment, _)| fragment.start < range.end)
                    {
                        self.assign_fragment_paint_metadata(
                            *fragment,
                            self.paint_metadata.boxes[self.world.boxes.index_of(owner)]
                                .content_clip,
                        );
                    }
                }
                PaintOrderEvent::Scrollbar(id) => {
                    let index = self.world.boxes.index_of(id);
                    let slot = self.scroll_extents[index]
                        .scrollbar_controls_index()
                        .unwrap();
                    let order = self.next_paint_order();
                    self.scrollbar_controls[slot].paint_order = Some(order);
                }
                PaintOrderEvent::BoxOutsetShadow(_)
                | PaintOrderEvent::BoxOutline(_)
                | PaintOrderEvent::EndBoxGroup(_)
                | PaintOrderEvent::BoxContents(_)
                | PaintOrderEvent::BoxCaret(_)
                | PaintOrderEvent::InlineSelection { .. }
                | PaintOrderEvent::PushStackingContext(_)
                | PaintOrderEvent::TableCollapsedBorders(_)
                | PaintOrderEvent::PopStackingContext(_) => {}
            }
        }
    }

    /// A scroller that owns a stacking context paints its controls inside
    /// that context after the outlines. Other controls follow clipped content
    /// and local paint group ends. Deferred outlines can paint after unrelated
    /// stacking contexts.
    fn place_scrollbar_events(&mut self) {
        let root = self.world.root;
        let root_owner = self.world.output_id(root);
        let events = &self.paint_metadata.events;
        if self.scrollbar_controls.is_empty() {
            return;
        }
        let root_outline = events.len() - 2;
        debug_assert_eq!(events[root_outline], PaintOrderEvent::BoxOutline(root));
        if self.scrollbar_controls.len() == 1 && self.scrollbar_controls[0].owner == root_owner {
            self.paint_metadata
                .events
                .insert(root_outline, PaintOrderEvent::Scrollbar(root));
            return;
        }

        let mut last_event_in_clip = vec![None; self.clip_chain.len()];
        let mut context_ends = vec![None; self.scrollbar_controls.len()];
        for (index, &event) in events.iter().enumerate() {
            let clip = match event {
                PaintOrderEvent::BoxBackground(id)
                | PaintOrderEvent::BoxOutsetShadow(id)
                | PaintOrderEvent::TableCollapsedBorders(id) => {
                    self.boxes[self.world.boxes.index_of(id)].clip_chain
                }
                // A descendant's effects and clip scope end at its pop.
                PaintOrderEvent::PopStackingContext(id) => {
                    let owner = self.world.boxes.index_of(id);
                    if let Some(slot) = self.scroll_extents[owner].scrollbar_controls_index() {
                        context_ends[slot] = Some(index);
                    }
                    self.boxes[owner].clip_chain
                }
                PaintOrderEvent::EndBoxGroup(owner)
                | PaintOrderEvent::BoxContents(owner)
                | PaintOrderEvent::InlineContents(owner)
                | PaintOrderEvent::BoxText(owner)
                | PaintOrderEvent::BoxCaret(owner)
                | PaintOrderEvent::InlineBox { owner, .. }
                | PaintOrderEvent::InlineText { owner, .. }
                | PaintOrderEvent::InlineSelection { owner, .. } => {
                    self.paint_metadata.boxes[self.world.boxes.index_of(owner)].content_clip
                }
                PaintOrderEvent::BoxOutline(_)
                | PaintOrderEvent::PushStackingContext(_)
                | PaintOrderEvent::Scrollbar(_) => None,
            };
            if let Some(clip) = clip {
                last_event_in_clip[clip.index()] = Some(index);
            }
        }
        // Every parent clip was assigned before its descendants.
        for (index, node) in self.clip_chain.iter().enumerate().rev() {
            if let Some(parent) = node.parent {
                let latest = last_event_in_clip[index];
                let ancestor = &mut last_event_in_clip[parent.index()];
                *ancestor = (*ancestor).max(latest);
            }
        }

        let mut insertions = self
            .scrollbar_controls
            .iter()
            .enumerate()
            .filter_map(|(slot, control)| {
                let owner = control.owner.index();
                let content_clip = self.paint_metadata.boxes[owner].content_clip?.index();
                let before = if control.owner == root_owner {
                    root_outline
                } else if let Some(end) = context_ends[slot] {
                    end
                } else {
                    last_event_in_clip[content_clip]? + 1
                };
                Some((
                    before,
                    std::cmp::Reverse(content_clip),
                    PaintOrderEvent::Scrollbar(self.world.boxes.id_at(owner)),
                ))
            })
            .collect::<Vec<_>>();
        insertions.sort_unstable_by_key(|&(before, clip, _)| (before, clip));
        let mut ordered = Vec::with_capacity(events.len() + insertions.len());
        let mut insertions = insertions.into_iter().peekable();
        for (index, event) in std::mem::take(&mut self.paint_metadata.events)
            .into_iter()
            .enumerate()
        {
            while insertions
                .peek()
                .is_some_and(|(before, _, _)| *before == index)
            {
                ordered.push(insertions.next().unwrap().2);
            }
            ordered.push(event);
        }
        debug_assert!(insertions.next().is_none());
        self.paint_metadata.events = ordered;
    }

    fn assign_owner_paint_metadata(&mut self, id: LayoutBoxId, text: bool) {
        let index = self.world.boxes.index_of(id);
        let Some(context) = self.world.boxes[index].inline_layout.as_ref() else {
            return;
        };
        let visible_lines = context.visible_lines(context.fragments.lines.len());
        let metadata = &self.paint_metadata.boxes[index];
        let clip = metadata.content_clip;
        for fragment_index in metadata.inline_fragments.clone() {
            let line_index = match self.fragments[fragment_index].kind {
                LayoutFragmentKind::Text { line_index, .. } if text => line_index,
                LayoutFragmentKind::InlineBox { line_index, .. } if !text => line_index,
                _ => continue,
            };
            if line_index < visible_lines {
                self.assign_fragment_paint_metadata(
                    LayoutFragmentId::from_index(fragment_index),
                    clip,
                );
            } else {
                // Keep the geometry and clip chain for CSSOM. Hit testing only
                // considers fragments that participate in paint order.
                self.fragments[fragment_index].clip_chain = clip;
            }
        }
    }

    fn assign_box_clip_metadata(
        &mut self,
        id: LayoutBoxId,
        ancestor_clip: Option<LayoutClipChainId>,
        viewport_clip: LayoutClipChainId,
        legacy_clips: &mut Vec<LayoutClipChainId>,
    ) {
        let world = self.world;
        let layout_box = &world.boxes[id];
        let index = world.boxes.index_of(id);
        // CSS overflow clips follow the containing-block chain, not the box
        // parent chain. In particular, an absolute/fixed descendant skips any
        // overflow clips between itself and its containing block. A
        // viewport-fixed descendant therefore starts from the viewport clip,
        // while a transformed/contained fixed descendant starts from the clip
        // accumulated by that fixed containing block. Blink maintains the
        // same separate in-flow, absolute-position and fixed-position clip
        // contexts in its paint property tree builder.
        let mut box_clip = if layout_box.style.is_absolute_positioned()
            || layout_box.style.is_fixed_positioned()
        {
            let mut positioned_clip = layout_box.positioned_containing_block.map_or(
                Some(viewport_clip),
                |containing_block| {
                    self.paint_metadata.boxes[world.boxes.index_of(containing_block)].content_clip
                },
            );
            // CSS clip applies to the entire subtree, including descendants
            // that skip an intermediate overflow clip.
            if positioned_clip != ancestor_clip && !legacy_clips.is_empty() {
                let mut retained = HashSet::new();
                let mut ancestor = positioned_clip;
                while let Some(id) = ancestor {
                    let clip = &self.clip_chain[id.index()];
                    if let LayoutClipKind::CssRect(owner) = clip.kind {
                        retained.insert(owner);
                    }
                    ancestor = clip.parent;
                }
                for &legacy_clip in legacy_clips.iter() {
                    let legacy = &self.clip_chain[legacy_clip.index()];
                    if let LayoutClipKind::CssRect(owner) = legacy.kind
                        && !retained.contains(&owner)
                    {
                        positioned_clip = Some(self.push_clip(
                            positioned_clip,
                            legacy.kind,
                            legacy.coordinate_space,
                            legacy.rect,
                        ));
                    }
                }
            }
            positioned_clip
        } else {
            ancestor_clip
        };
        let legacy_rect = layout_box
            .style
            .legacy_clip_rect(self.boxes[index].border_box);
        let owner = LayoutOutputBoxId::from_index(index);
        if let Some(rect) = legacy_rect {
            let clip = self.push_clip(
                box_clip,
                LayoutClipKind::CssRect(owner),
                self.boxes[index].coordinate_space,
                rect,
            );
            box_clip = Some(clip);
            legacy_clips.push(clip);
        }
        self.boxes[index].clip_chain = box_clip;
        if let Some(slot) = self.scroll_extents[index].scrollbar_controls_index() {
            self.scrollbar_controls[slot].clip_chain = if id == world.root {
                Some(viewport_clip)
            } else {
                box_clip
            };
        }

        let child_clip = if id != world.root
            && !world.is_viewport_defining_body(id)
            && layout_box.clips_descendant_paint()
        {
            Some(self.push_clip(
                box_clip,
                LayoutClipKind::Overflow(owner),
                self.boxes[index].coordinate_space,
                self.scroll_extents[index].scrollport,
            ))
        } else {
            box_clip
        };
        self.paint_metadata.boxes[index].content_clip = child_clip;
        for &child in &layout_box.children {
            self.assign_box_clip_metadata(child, child_clip, viewport_clip, legacy_clips);
        }
        if legacy_rect.is_some() {
            legacy_clips.pop();
        }
    }

    fn assign_fragment_paint_metadata(
        &mut self,
        fragment_id: LayoutFragmentId,
        clip_chain: Option<LayoutClipChainId>,
    ) {
        match self.fragments[fragment_id.index()].kind {
            LayoutFragmentKind::Box { .. }
            | LayoutFragmentKind::InlineBox { .. }
            | LayoutFragmentKind::Text { .. } => {}
            LayoutFragmentKind::Line { .. } => return,
        }
        let order = self.next_paint_order();
        let fragment = &mut self.fragments[fragment_id.index()];
        fragment.clip_chain = clip_chain;
        fragment.paint_order = Some(order);
    }

    fn next_paint_order(&mut self) -> u32 {
        let order = u32::try_from(self.paint_order_count)
            .expect("one frozen layout tree exceeded the u32 paint-order limit");
        self.paint_order_count = self.paint_order_count.saturating_add(1);
        order
    }

    fn push_clip(
        &mut self,
        parent: Option<LayoutClipChainId>,
        kind: LayoutClipKind,
        coordinate_space: LayoutCoordinateSpaceId,
        rect: LayoutRect,
    ) -> LayoutClipChainId {
        let id = LayoutClipChainId::from_index(self.clip_chain.len());
        self.clip_chain.push(LayoutClipNode {
            parent,
            kind,
            coordinate_space,
            rect,
        });
        id
    }

    pub(crate) fn document_content_size(&self) -> LayoutSize {
        let root = self.world.boxes.index_of(self.world.root);
        let root_layout = self.world.boxes[root].final_layout.location;
        let layout_translation = LayoutTransform2D::translation(root_layout.x, root_layout.y);
        let overflow = layout_translation
            .concatenate(self.resolved_transforms[root].transform)
            .map_rect(self.scrollable_overflow[root])
            .bounding_rect()
            .union(
                layout_translation
                    .map_rect(self.boxes[root].margin_box)
                    .bounding_rect(),
            );
        LayoutSize::new(
            (self.viewport.css_width as f32).max(overflow.right().max(0.0)),
            (self.viewport.css_height as f32).max(overflow.bottom().max(0.0)),
        )
    }

    fn into_frozen_tree(
        self,
        source_root: N,
        content_size: LayoutSize,
        embedded_frames: Vec<crate::FrozenEmbeddedFrame<N>>,
        scroll_projection: Option<Box<ScrollProjection<N>>>,
    ) -> FrozenLayoutTree<N> {
        let root_box = LayoutOutputBoxId::from_index(self.world.boxes.index_of(self.world.root));
        let viewport_coordinate_space = FrozenCoordinateSpace::VIEWPORT;
        let viewport_scroll = self.viewport_scroll;
        let coordinate_spaces =
            self.coordinate_spaces
                .into_iter()
                .enumerate()
                .map(|(index, space)| {
                    space.in_viewport(LayoutOutputBoxId::from_index(index), viewport_scroll)
                });
        let world = self.world;
        let mut split_inline_boxes = HashMap::<N, Vec<LayoutOutputBoxId>>::new();
        let boxes = self
            .boxes
            .into_iter()
            .zip(self.box_sources)
            .zip(self.principal_sources)
            .zip(self.hit_sources)
            .zip(self.scroll_extents)
            .zip(coordinate_spaces)
            .map(
                |(
                    ((((geometry, geometry_source), principal_source), hit_source), scroll_extent),
                    coordinate_space,
                )| {
                    let layout_box = &world.boxes[geometry.id.index()];
                    if layout_box.kind == crate::LayoutBoxKind::InlineContinuation
                        && let Some(owner) = geometry_source
                    {
                        split_inline_boxes.entry(owner).or_default();
                    }
                    let display = layout_box.style.display();
                    let css_sizing = (principal_source.is_some()
                        && !matches!(
                            display,
                            crate::LayoutDisplay::None | crate::LayoutDisplay::Contents
                        )
                        && (!display.is_inline_flow() || layout_box.is_replaced()))
                    .then_some(CssSizing {
                        box_kind: match layout_box.style.numeric().box_sizing() {
                            taffy::BoxSizing::ContentBox => CssSizingBox::Content,
                            taffy::BoxSizing::BorderBox => CssSizingBox::Border,
                        },
                        horizontal: layout_box.style.uses_horizontal_writing_mode(),
                    });
                    let resolved_grid_tracks = world
                        .grid_layout_outputs
                        .get(&self.world.boxes.id_at(geometry.id.index()))
                        .and_then(|output| output.resolved_tracks.as_ref())
                        .cloned();
                    FrozenLayoutBox {
                        display,
                        list_marker_position: layout_box.style.list_marker_position(),
                        geometry,
                        scroll_extent,
                        coordinate_space,
                        geometry_source,
                        principal_source,
                        hit_source,
                        pseudo: layout_box.pseudo,
                        css_sizing,
                        svg_layout: None,
                        resolved_grid_tracks,
                    }
                },
            )
            .collect::<Vec<_>>();
        if !split_inline_boxes.is_empty() {
            for (id, _, _) in world.boxes_in_tree_order() {
                let output_id = world.output_id(id);
                if let Some(group) = boxes[output_id.index()]
                    .geometry_source
                    .and_then(|source| split_inline_boxes.get_mut(&source))
                {
                    group.push(output_id);
                }
            }
        }
        let mut tree = FrozenLayoutTree::new(
            source_root,
            self.viewport,
            self.viewport_scroll,
            content_size,
            root_box,
            boxes,
            self.fragments,
            self.inline_box_models,
            self.scroll_proxy_links,
            viewport_coordinate_space,
            self.clip_chain,
            embedded_frames,
        );
        tree.split_inline_boxes = split_inline_boxes;
        tree.scrollbar_controls = self.scrollbar_controls;
        tree.scroll_projection = scroll_projection;
        tree
    }
}

fn inline_fragment_box_model<N>(
    world: &LayoutWorld<N>,
    owner_index: usize,
    fragment: &crate::inline::InlineBoxFragment,
) -> LayoutFragmentBoxModel
where
    N: Copy + Debug + Eq + Hash,
{
    let owner = world.boxes.id_at(owner_index);
    let content_origin = world.inline_content_origin(owner);
    let containing_width = crate::overflow::query_content_box_size(world, owner).width;
    let inline_box = &world.boxes[fragment.box_id];
    let style = &inline_box.style;
    let numeric = style.numeric();
    let padding = numeric.padding().resolve_or_zero(
        Some(containing_width),
        crate::style::resolve_stylo_calc_value,
    );
    let border = numeric.border().resolve_or_zero(
        Some(containing_width),
        crate::style::resolve_stylo_calc_value,
    );
    let margin = numeric.margin().resolve_or_zero(
        Some(containing_width),
        crate::style::resolve_stylo_calc_value,
    );
    let ltr = style.direction() == crate::style::InlineDirection::Ltr;
    let has_left_edge = if ltr {
        fragment.has_start_edge
    } else {
        fragment.has_end_edge
    };
    let has_right_edge = if ltr {
        fragment.has_end_edge
    } else {
        fragment.has_start_edge
    };
    let left_margin = if has_left_edge {
        margin.left.max(0.0)
    } else {
        0.0
    };
    let right_margin = if has_right_edge {
        margin.right.max(0.0)
    } else {
        0.0
    };
    let left_padding = if has_left_edge { padding.left } else { 0.0 };
    let right_padding = if has_right_edge { padding.right } else { 0.0 };
    let left_border = if has_left_edge { border.left } else { 0.0 };
    let right_border = if has_right_edge { border.right } else { 0.0 };
    let border_box = LayoutRect::new(
        content_origin.x + fragment.rect.x + left_margin,
        content_origin.y + fragment.rect.y - padding.top - border.top,
        (fragment.rect.width - left_margin - right_margin).max(0.0),
        fragment.rect.height + padding.top + padding.bottom + border.top + border.bottom,
    );
    let padding_box = inset_rect(
        border_box,
        border.top,
        right_border,
        border.bottom,
        left_border,
    );
    let content_box = inset_rect(
        padding_box,
        padding.top,
        right_padding,
        padding.bottom,
        left_padding,
    );
    let margin_box = outset_rect(
        border_box,
        margin.top,
        right_margin,
        margin.bottom,
        left_margin,
    );
    LayoutFragmentBoxModel {
        content: content_box,
        padding: padding_box,
        border: border_box,
        margin: margin_box,
    }
}

#[cfg(test)]
mod dependency_tests {
    use super::*;

    #[test]
    fn repaint_applies_new_paint_with_unchanged_layout_style() {
        use crate::{
            LayoutBoxKind, LayoutElementCategory, LayoutElementSemantics, LayoutNamespace,
            PaintColor,
        };
        use style::{
            properties::{ComputedValues, style_structs::Font},
            servo_arc::Arc,
            values::computed::{Color, Display},
        };

        let initial = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut computed = (*initial).clone();
        computed.mutate_box().set_display(Display::Block);
        let computed = Arc::new(computed);
        let box_for = |source: usize| {
            LayoutWorld::new_box(
                Some(source),
                None,
                None,
                source.to_string(),
                None,
                Some(LayoutElementSemantics::new(
                    LayoutNamespace::Html,
                    "div",
                    LayoutElementCategory::Generic,
                    None,
                )),
                None,
                LayoutBoxKind::PrincipalBlock,
                crate::ResolvedLayoutStyle::from_stylo(computed.clone()),
                None,
            )
        };
        let mut world = LayoutWorld::new(box_for(0), false);
        let first = world.root;
        let second = world.boxes.insert(box_for(1));
        world.source_mapping.extend([(0, first), (1, second)]);
        let mut retained = RetainedLayoutWorld {
            world,
            viewport: LayoutViewport::new(100, 100, 1.0),
            reusable_layout: true,
            paint: None,
        };
        let mut painted = (*computed).clone();
        painted
            .mutate_background()
            .set_background_color(Color::BLACK);
        let painted = Arc::new(painted);
        assert!(retained.update_repaint_styles(vec![(0, painted.clone()), (1, painted)]));
        for id in [first, second] {
            let style = &retained.world.boxes[id].style;
            assert_eq!(
                style.background_color(),
                PaintColor::new(0.0, 0.0, 0.0, 1.0)
            );
        }

        let mut grid = (*computed).clone();
        grid.mutate_box().set_display(Display::Grid);
        assert!(!retained.update_repaint_styles(vec![(0, Arc::new(grid))]));
        assert_eq!(
            retained.world.boxes[first].style.display(),
            crate::LayoutDisplay::Block,
        );
    }

    #[test]
    fn sticky_resolves_a_scroll_space_outside_its_layout_parent_chain() {
        fn box_for(id: usize) -> crate::world::LayoutBox<usize> {
            LayoutWorld::new_box(
                Some(id),
                None,
                None,
                id.to_string(),
                None,
                None,
                None,
                crate::LayoutBoxKind::PrincipalBlock,
                crate::ResolvedLayoutStyle::synthetic(
                    crate::LayoutDisplay::Block,
                    taffy::Style::default(),
                    crate::PaintColor::TRANSPARENT,
                ),
                None,
            )
        }
        let mut world = LayoutWorld::new(box_for(0), false);
        world.boxes.extend([box_for(1), box_for(2)]);
        for layout_box in world.boxes.values_mut() {
            layout_box.final_layout.size = taffy::Size {
                width: 1000.0,
                height: 1000.0,
            };
        }
        let root = LayoutBoxId::from_index(0);
        let scroller = LayoutBoxId::from_index(2);
        world.boxes[1].parent = Some(scroller);
        world.boxes[1].layout_parent = Some(root);
        world.boxes[1].style = crate::ResolvedLayoutStyle::synthetic(
            crate::LayoutDisplay::Block,
            taffy::Style {
                inset: taffy::Rect {
                    top: taffy::style_helpers::length(10.0),
                    ..taffy::Rect::auto()
                },
                ..taffy::Style::default()
            },
            crate::PaintColor::TRANSPARENT,
        )
        .with_position(crate::LayoutPosition::Sticky);
        world.boxes[1].final_layout.size = taffy::Size {
            width: 20.0,
            height: 20.0,
        };
        world.boxes[2].layout_parent = Some(root);
        world.boxes[2].parent = Some(root);
        world.boxes[2].final_layout.location.y = 40.0;
        let mut projection = OutputProjection::new(&world, LayoutViewport::new(100, 100, 1.0));
        projection.scroll_extents = (0..3)
            .map(|index| LayoutScrollExtent {
                scrollport: LayoutRect::new(0.0, 0.0, 100.0, 100.0),
                scrollable_overflow: LayoutRect::ZERO,
                scroll_size: LayoutSize::new(100.0, 100.0),
                applied_offset: LayoutPoint::ZERO,
                minimum_offset: LayoutPoint::ZERO,
                maximum_offset: LayoutPoint::ZERO,
                is_scroll_container: index == 2,
                allows_user_scroll_x: false,
                allows_user_scroll_y: false,
                allows_scroll_chaining: [true; 2],
                clips_overflow: false,
                scrollbar_controls: None,
            })
            .collect();
        projection.build_coordinate_spaces(false, false).unwrap();
        let sticky = projection.coordinate_spaces[1]
            .in_viewport(LayoutOutputBoxId::from_index(1), projection.viewport_scroll);
        assert_eq!(
            sticky.local_to_viewport.map_point(LayoutPoint::ZERO).y,
            50.0
        );
        // The output pass borrows the numeric world and never patches locations.
        assert_eq!(world.boxes[1].final_layout.location.y, 0.0);
    }
}
