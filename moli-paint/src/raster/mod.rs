// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Vello CPU pixel rendering, RGBA readback and bounded software-filter surfaces.

mod filters;
mod shadows;
mod svg_filter;
mod svg_image;
#[cfg(test)]
mod tests;
#[cfg(feature = "molio")]
mod text_shadow;

#[cfg(feature = "molio")]
use crate::geometry::to_backend_rect;
use crate::geometry::{device_transform, to_backend_shape, translate_fragment};
use crate::scene::{paint_fragment, sanitize_unit, to_backend_blend_mode, to_backend_color};
use crate::validation::validate_fragment_stream;
use crate::{PaintError, RasterImage};
use anyrender::ImageRenderer;
use anyrender::PaintScene;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use filters::{apply_software_color_filter, filter_input_bounds};
use moli_layout::{
    PaintCaptureSurface, PaintColor, PaintFilter, PaintFragment, PaintSnapshot, PaintSvgImage,
};
use peniko::kurbo::{Affine, Rect, Shape};
use peniko::{
    Blob, Extend, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
    ImageSampler,
};
#[cfg(feature = "pdf")]
pub(crate) use shadows::box_shadow_bounds;
pub(crate) use shadows::paint_box_shadow;
use std::ops::Range;
use std::sync::Arc;
use svg_filter::{FilterArea, FilterImage, FilterPlan};
pub use svg_image::RasterCache;

/// Maximum estimated bytes simultaneously owned by the output, filters,
/// shadow masks and temporary SVG tiles in one raster call.
pub const MAX_TRANSIENT_RASTER_BYTES: usize = 256 * 1024 * 1024;

/// The device-pixel dimensions and storage size of a tightly packed 32-bit target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasterBufferLayout {
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
}

impl RasterBufferLayout {
    fn bounds(self) -> Rect {
        Rect::new(0.0, 0.0, f64::from(self.width), f64::from(self.height))
    }
}

/// The channel order of a caller's straight-alpha pixel buffer.
#[derive(Clone, Copy)]
pub enum RasterPixelFormat {
    Rgba8,
    Bgra8,
}

/// Rasterizes a native SVG image into row-major, straight-alpha RGBA8 pixels.
pub fn raster_svg_scene(
    scene: &moli_layout::svg::SvgPaintScene,
    width: u32,
    height: u32,
) -> Result<RasterImage, PaintError> {
    let mut snapshot = PaintSnapshot::new(
        moli_layout::PaintViewport::new(width, height, 1.0),
        moli_layout::PaintColor::TRANSPARENT,
    );
    let size = scene.size();
    scene.paint_image(
        &mut snapshot,
        moli_layout::LayoutTransform2D::scale(
            f64::from(width) / f64::from(size.width),
            f64::from(height) / f64::from(size.height),
        ),
    );
    raster_snapshot(&snapshot)
}

/// Rasterizes an owned snapshot to row-major, straight-alpha RGBA8 pixels with Vello CPU.
pub fn raster_snapshot(snapshot: &PaintSnapshot) -> Result<RasterImage, PaintError> {
    RasterCache::default().raster_snapshot(snapshot)
}

impl RasterCache {
    /// Rasterize a frame, reusing pixels from immutable resources at the same scale.
    pub fn raster_snapshot(&mut self, snapshot: &PaintSnapshot) -> Result<RasterImage, PaintError> {
        let (dimensions, filter_depth) = validated_snapshot_layout(snapshot)?;
        let mut rgba = vec![0; dimensions.byte_len];
        let mut resources = self.resources(dimensions.byte_len);
        render_snapshot_with_resources(
            snapshot,
            dimensions,
            filter_depth,
            &mut rgba,
            &mut resources,
        )?;
        unpremultiply::<false>(&mut rgba);
        Ok(RasterImage {
            width: dimensions.width,
            height: dimensions.height,
            rgba,
        })
    }
}

/// Append a snapshot to an existing AnyRender scene in device pixels.
///
/// The snapshot's capture surface clips the appended content. Software
/// effects use bounded raster surfaces sized for the affected regions.
/// A paint error leaves the destination scene untouched.
pub fn append_snapshot_to_scene(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
) -> Result<(), PaintError> {
    let output = capture_bounds(snapshot.surface)?;
    validate_fragment_stream(snapshot)?;
    let mut recording = anyrender::Scene::new();
    recording.push_clip_layer(peniko::Fill::NonZero, Affine::IDENTITY, &output);
    let mut resources = RasterPaintResources::new(0);
    paint_snapshot_contents(&mut recording, snapshot, output, &mut resources)?;
    recording.pop_layer();
    scene.append_scene(recording, Affine::IDENTITY);
    Ok(())
}

/// Computes the required device-pixel buffer layout before storage is allocated.
pub fn raster_buffer_layout(
    css_width: f32,
    css_height: f32,
    device_scale: f32,
) -> Result<RasterBufferLayout, PaintError> {
    let dimensions = validate_dimensions(PaintCaptureSurface::new(
        css_width,
        css_height,
        device_scale,
    ))?;
    validate_resource_budget(dimensions, 0)?;
    Ok(dimensions)
}

/// Paints directly into the caller's tightly packed pixel buffer.
/// The slice must contain exactly the number of bytes required by the snapshot.
pub fn raster_snapshot_into(
    snapshot: &PaintSnapshot,
    pixels: &mut [u8],
    format: RasterPixelFormat,
) -> Result<RasterBufferLayout, PaintError> {
    let (dimensions, filter_depth) = validated_snapshot_layout(snapshot)?;
    if pixels.len() != dimensions.byte_len {
        return Err(PaintError::UnexpectedBufferLength {
            expected: dimensions.byte_len,
            actual: pixels.len(),
        });
    }
    render_snapshot(snapshot, dimensions, filter_depth, pixels)?;
    convert_raster_output(pixels, format);
    Ok(dimensions)
}

/// Finds the affected device-pixel rows when a snapshot only changes raster
/// image contents. Anything that may change other paint or sample outside the
/// damaged rows conservatively invalidates the viewport.
#[cfg(feature = "molio")]
pub fn raster_damage_rows(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Range<u32> {
    let full = 0..layout.height;
    if previous.viewport != current.viewport
        || previous.surface != current.surface
        || previous.raster_crop.is_some()
        || current.raster_crop.is_some()
        || previous.canvas_color != current.canvas_color
        || previous.fragments != current.fragments
        || previous.fonts != current.fonts
        || previous.svg_images != current.svg_images
        || previous.images.len() != current.images.len()
    {
        return full;
    }
    if previous
        .images
        .iter()
        .zip(&current.images)
        .all(|(old, new)| old.same_source(new))
    {
        return 0..0;
    }
    let scale = f64::from(current.surface.device_scale);
    let grid = current.pixel_grid();
    let mut top = layout.height;
    let mut bottom = 0;
    for fragment in &current.fragments {
        let (id, rect, transform) = match fragment {
            PaintFragment::Backdrop { .. } => return full,
            PaintFragment::PushLayer { filters, .. } if !filters.is_empty() => return full,
            PaintFragment::Border {
                fallback_for: Some(id),
                rect,
                transform,
                ..
            } => (
                *id,
                grid.snap_rect(*rect).and_then(to_backend_rect),
                *transform,
            ),
            PaintFragment::Image(image) => (
                image.image,
                grid.snap_rect(image.destination).and_then(to_backend_rect),
                image.transform,
            ),
            PaintFragment::Tiles(tiles) => match tiles.source {
                moli_layout::PaintTileSource::Image(id, _) => (
                    id,
                    crate::scene::tiles::grid_coverage(tiles.grid, grid),
                    tiles.transform,
                ),
                _ => continue,
            },
            _ => continue,
        };
        let Some((old, new)) = previous.image(id).zip(current.image(id)) else {
            return full;
        };
        if old.same_source(new) {
            continue;
        }
        let Some(rect) = rect else { return full };
        let bounds = device_transform(transform, scale).transform_rect_bbox(rect);
        if !bounds.is_finite() {
            return full;
        }
        // Widen to include the antialiasing fringe at transformed edges.
        if bounds.x1 > -2.0 && bounds.x0 < f64::from(layout.width) + 2.0 {
            let first = (bounds.y0.floor() - 2.0) as u32;
            let end = ((bounds.y1.ceil() + 2.0) as u32).min(layout.height);
            if first < end {
                top = top.min(first);
                bottom = bottom.max(end);
            }
        }
    }
    if top < bottom { top..bottom } else { 0..0 }
}

/// Repaints full-width rows of an existing viewport buffer, rounded out to
/// backend tile rows. Other rows retain the pixels established by damage
/// tracking. Filter-bearing snapshots use the regular full-surface path.
#[cfg(feature = "molio")]
pub fn raster_snapshot_rows_into(
    snapshot: &PaintSnapshot,
    pixels: &mut [u8],
    format: RasterPixelFormat,
    rows: Range<u32>,
) -> Result<RasterBufferLayout, PaintError> {
    RasterCache::default().raster_rows_into(snapshot, pixels, format, rows)
}

#[cfg(feature = "molio")]
impl RasterCache {
    /// Paint full-width damage rows using the same cache as whole frames.
    pub fn raster_rows_into(
        &mut self,
        snapshot: &PaintSnapshot,
        pixels: &mut [u8],
        format: RasterPixelFormat,
        rows: Range<u32>,
    ) -> Result<RasterBufferLayout, PaintError> {
        self.raster_ranges_into(snapshot, pixels, format, std::slice::from_ref(&rows))
            .map(|(layout, _)| layout)
    }

    /// Repaint disjoint device row runs, validating the snapshot once. Returns
    /// the layout and the number of rows rendered after backend tile alignment.
    /// Sorted inputs let adjacent aligned runs coalesce. Disjoint runs share
    /// the recorded scene unless image decode pressure requires smaller inputs.
    pub fn raster_ranges_into(
        &mut self,
        snapshot: &PaintSnapshot,
        pixels: &mut [u8],
        format: RasterPixelFormat,
        rows: &[Range<u32>],
    ) -> Result<(RasterBufferLayout, u32), PaintError> {
        let (layout, filter_depth) = validated_snapshot_layout(snapshot)?;
        if pixels.len() != layout.byte_len {
            return Err(PaintError::UnexpectedBufferLength {
                expected: layout.byte_len,
                actual: pixels.len(),
            });
        }
        let mut aligned = rows
            .iter()
            .filter_map(|range| {
                let end = range.end.min(layout.height);
                // Keep Vello CPU's four-pixel tile grid anchored at the origin.
                (range.start < end).then(|| {
                    let start = range.start / TILE_SIZE * TILE_SIZE;
                    start..(end.div_ceil(TILE_SIZE) * TILE_SIZE).min(layout.height)
                })
            })
            .peekable();
        let mut runs = std::iter::from_fn(|| {
            let mut run = aligned.next()?;
            while let Some(next) = aligned.next_if(|r| r.start <= run.end && r.end >= run.start) {
                run.start = run.start.min(next.start);
                run.end = run.end.max(next.end);
            }
            Some(run)
        });
        let Some(first) = runs.next() else {
            return Ok((layout, 0));
        };
        let full = (first.start == 0 && first.end == layout.height) || filter_depth > 0;
        if full {
            self.text_shadows.begin_frame(snapshot, layout);
        }
        let mut resources = self.resources(layout.byte_len);
        if full {
            resources.viewport = true;
            match render_snapshot_with_resources(
                snapshot,
                layout,
                filter_depth,
                pixels,
                &mut resources,
            ) {
                Err(PaintError::ImageBudget | PaintError::TransientRasterBudgetExceeded { .. })
                    if self.text_shadows.used_bitmap() =>
                {
                    // Converted bitmaps also count against the job's budget. A
                    // cold paint can fit even if the retained images did not.
                    render_snapshot(snapshot, layout, filter_depth, pixels)?;
                }
                result => result?,
            }
            convert_raster_output(pixels, format);
            return Ok((layout, layout.height));
        }

        let mut rendered = 0u32;
        let mut recorded: Option<VelloCpuImageRenderer> = None;
        for run in std::iter::once(first).chain(runs) {
            let height = run.end - run.start;
            let stride = layout.width as usize * 4;
            let span = run.start as usize * stride..run.end as usize * stride;
            if let Some(renderer) = &mut recorded {
                // Vello keeps the flushed scene until reset. Change only the
                // output window so these rows use the exact same coverage.
                renderer.render_rows(run, |_| {}, &mut pixels[span.clone()]);
            } else {
                recorded =
                    render_rows_with_resources(snapshot, layout, pixels, run, &mut resources)?;
            }
            convert_raster_output(&mut pixels[span], format);
            rendered = rendered.saturating_add(height);
        }
        Ok((layout, rendered))
    }
}

const TILE_SIZE: u32 = 4;
// Vello rounds each extent in u16 coordinates. The horizontal depth
// buckets span 128 pixels, while rows only need four-pixel tile alignment.
// Offscreen targets such as shadow masks have the same constraints.
const DEPTH_BUCKET_WIDTH: u32 = 128;
const MAX_WIDTH: u32 = (u16::MAX as u32 / DEPTH_BUCKET_WIDTH) * DEPTH_BUCKET_WIDTH;
const MAX_HEIGHT: u32 = (u16::MAX as u32 / TILE_SIZE) * TILE_SIZE;

fn check_backend_size(width: f64, height: f64) -> Result<(), PaintError> {
    let max_dimension = if width > f64::from(MAX_WIDTH) {
        MAX_WIDTH
    } else if height > f64::from(MAX_HEIGHT) {
        MAX_HEIGHT
    } else {
        return Ok(());
    };
    Err(PaintError::BackendDimensionLimit {
        width,
        height,
        max_dimension,
    })
}

fn half_band(height: u32) -> u32 {
    (height.div_ceil(TILE_SIZE) / 2) * TILE_SIZE
}

// Only pixel pressure can be relieved by painting less at a time. Stop at
// one tile if overlapping inputs still do not fit. A read error propagates
// immediately, even when the first band has already been painted.
fn render_bands(
    snapshot: &PaintSnapshot,
    layout: RasterBufferLayout,
    pixels: &mut [u8],
    rows: Range<u32>,
    height: u32,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let mut start = rows.start;
    let mut step = height;
    while start < rows.end {
        let end = (start + step).min(rows.end);
        let remaining = resources.remaining_bytes;
        let images = Rect::new(
            0.,
            f64::from(start),
            f64::from(layout.width),
            f64::from(end),
        );
        let result = render_snapshot_band(snapshot, layout, pixels, start..end, images, resources);
        resources.remaining_bytes = remaining;
        match result {
            Err(PaintError::ImageBudget) if end - start > TILE_SIZE => {
                step = half_band(end - start);
            }
            other => {
                other?;
                start = end;
            }
        }
    }
    Ok(())
}

fn render_snapshot_band(
    snapshot: &PaintSnapshot,
    layout: RasterBufferLayout,
    pixels: &mut [u8],
    rows: Range<u32>,
    images: Rect,
    resources: &mut RasterPaintResources,
) -> Result<VelloCpuImageRenderer, PaintError> {
    let row_bytes = layout.width as usize * 4;
    let target = &mut pixels[rows.start as usize * row_bytes..rows.end as usize * row_bytes];
    // Retain the full scene's origin through path flattening and coverage
    // calculation. Translating an already recorded scene can change edge
    // alpha even for an integer translation by a whole tile.
    // A smaller image decode window must not narrow the sampling region
    // of unchanged shadows and other scene content.
    let mut renderer = VelloCpuImageRenderer::new(layout.width, layout.height);
    let mut result = Ok(());
    renderer.render_rows(
        rows,
        |scene| {
            paint_canvas(scene, snapshot.canvas_color, layout.bounds());
            result = paint_fragment_stream_with_images(
                scene,
                snapshot,
                &snapshot.fragments,
                f64::from(snapshot.surface.device_scale),
                layout.bounds(),
                images,
                resources,
            )
            .and_then(|()| resources.check_budget(scene.filter_memory_bytes()));
            if result.is_err() {
                scene.reset();
            }
        },
        target,
    );
    result.map(|()| renderer)
}

fn convert_raster_output(pixels: &mut [u8], format: RasterPixelFormat) {
    match format {
        RasterPixelFormat::Rgba8 => unpremultiply::<false>(pixels),
        RasterPixelFormat::Bgra8 => unpremultiply::<true>(pixels),
    }
}

fn validated_snapshot_layout(
    snapshot: &PaintSnapshot,
) -> Result<(RasterBufferLayout, usize), PaintError> {
    let dimensions = validate_dimensions(snapshot.surface)?;
    let filter_depth = validate_fragment_stream(snapshot)?;
    validate_resource_budget(dimensions, filter_depth)?;
    Ok((dimensions, filter_depth))
}

/// Paints premultiplied RGBA into the supplied pixel buffer.
fn render_snapshot(
    snapshot: &PaintSnapshot,
    dimensions: RasterBufferLayout,
    filter_depth: usize,
    pixels: &mut [u8],
) -> Result<(), PaintError> {
    let mut cache = RasterCache::default();
    let mut resources = cache.resources(dimensions.byte_len);
    render_snapshot_with_resources(snapshot, dimensions, filter_depth, pixels, &mut resources)
}

// Vello keeps its glyph outlines, hinting instances and scratch allocations
// across resets. Keep just one matching viewport on the raster worker.
#[cfg(feature = "molio")]
struct ViewportRenderer {
    layout: RasterBufferLayout,
    backend: Box<VelloCpuImageRenderer>,
}

fn render_snapshot_with_resources(
    snapshot: &PaintSnapshot,
    dimensions: RasterBufferLayout,
    filter_depth: usize,
    pixels: &mut [u8],
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let remaining = resources.remaining_bytes;
    let mut result = Ok(());
    #[cfg(feature = "molio")]
    let previous = resources
        .cache
        .as_deref_mut()
        .filter(|_| resources.viewport)
        .and_then(|cache| cache.viewport.take())
        .filter(|previous| previous.layout == dimensions);
    #[cfg(feature = "molio")]
    let mut renderer = previous
        .map(|previous| previous.backend)
        .unwrap_or_else(|| {
            Box::new(VelloCpuImageRenderer::new(
                dimensions.width,
                dimensions.height,
            ))
        });
    #[cfg(not(feature = "molio"))]
    let mut renderer = VelloCpuImageRenderer::new(dimensions.width, dimensions.height);
    renderer.render(
        |scene| {
            result = paint_snapshot_contents(scene, snapshot, dimensions.bounds(), resources)
                .and_then(|()| resources.check_budget(scene.filter_memory_bytes()));
            if result.is_err() {
                scene.reset();
            }
        },
        pixels,
    );
    if matches!(result, Err(PaintError::ImageBudget))
        && dimensions.height > TILE_SIZE
        && filter_depth == 0
    {
        drop(renderer);
        resources.remaining_bytes = remaining;
        let smaller = half_band(dimensions.height);
        return render_bands(
            snapshot,
            dimensions,
            pixels,
            0..dimensions.height,
            smaller,
            resources,
        );
    }
    #[cfg(feature = "molio")]
    if result.is_ok()
        && resources.viewport
        && let Some(cache) = resources.cache.as_deref_mut()
    {
        // Full-screen canvas images have new blob identities on every frame.
        // Discard their conversions and all recorded drawing commands now.
        renderer.reset();
        renderer.clear_image_cache();
        cache.viewport = Some(ViewportRenderer {
            layout: dimensions,
            backend: renderer,
        });
    }
    result
}

// Keep the visible input identical to full paint. A band-sized mask can
// change a blurred shadow's sampling even when the caster did not move.
// Only the memory-pressure fallback limits scene construction to a band.
#[cfg(feature = "molio")]
fn render_rows_with_resources(
    snapshot: &PaintSnapshot,
    dimensions: RasterBufferLayout,
    pixels: &mut [u8],
    rows: Range<u32>,
    resources: &mut RasterPaintResources,
) -> Result<Option<VelloCpuImageRenderer>, PaintError> {
    let remaining = resources.remaining_bytes;
    let result = render_snapshot_band(
        snapshot,
        dimensions,
        pixels,
        rows.clone(),
        dimensions.bounds(),
        resources,
    );
    resources.remaining_bytes = remaining;
    if matches!(result, Err(PaintError::ImageBudget)) && dimensions.height > TILE_SIZE {
        render_bands(
            snapshot,
            dimensions,
            pixels,
            rows,
            half_band(dimensions.height),
            resources,
        )?;
        return Ok(None);
    }
    result.map(Some)
}

fn paint_snapshot_contents(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    output: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    paint_canvas(scene, snapshot.canvas_color, output);
    paint_fragment_stream(
        scene,
        snapshot,
        &snapshot.fragments,
        f64::from(snapshot.surface.device_scale),
        output,
        resources,
    )
}

// Vello's Pixmap stores premultiplied channels; RasterImage and our software
// color filters consume straight-alpha RGBA. Convert at each backend readback.
fn unpremultiply<const BGRA: bool>(rgba: &mut [u8]) {
    // Opaque viewport pixels need only a channel swap for BGRA. Test a
    // block at a time so both loops can vectorize, even on unaligned rows.
    let (blocks, tail) = rgba.as_chunks_mut::<4>().0.as_chunks_mut::<128>();
    for block in blocks {
        let mask = block
            .iter()
            .fold(u32::MAX, |mask, px| mask & u32::from_le_bytes(*px));
        if mask >> 24 == 255 {
            if BGRA {
                for pixel in block {
                    // Little-endian ABGR -> RGBA -> ARGB.
                    *pixel = u32::from_le_bytes(*pixel)
                        .swap_bytes()
                        .rotate_right(8)
                        .to_le_bytes();
                }
            }
        } else {
            convert_sparse_pixels::<BGRA>(block);
        }
    }
    convert_sparse_pixels::<BGRA>(tail);
}

fn convert_sparse_pixels<const BGRA: bool>(pixels: &mut [[u8; 4]]) {
    // A thin stroke leaves most of its bounding box untouched. Only skip
    // transparent black: zero alpha with nonzero RGB still needs clearing.
    let (blocks, tail) = pixels.as_chunks_mut::<8>();
    for block in blocks {
        if *block != [[0; 4]; 8] {
            convert_pixels::<BGRA>(block);
        }
    }
    convert_pixels::<BGRA>(tail);
}

fn convert_pixels<const BGRA: bool>(pixels: &mut [[u8; 4]]) {
    for pixel in pixels {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
        if BGRA {
            pixel.swap(0, 2);
        }
    }
}

fn validate_resource_budget(
    dimensions: RasterBufferLayout,
    max_filter_depth: usize,
) -> Result<(), PaintError> {
    // Reserve the CPU framebuffer and a conservative allowance for nested
    // filters. Effect execution checks the size of its actual work surfaces.
    let surface_count = max_filter_depth.saturating_add(1);
    let required_bytes = dimensions.byte_len.saturating_mul(surface_count);
    if required_bytes > MAX_TRANSIENT_RASTER_BYTES {
        return Err(PaintError::TransientRasterBudgetExceeded {
            required_bytes,
            max_bytes: MAX_TRANSIENT_RASTER_BYTES,
        });
    }
    Ok(())
}

pub(crate) fn capture_bounds(surface: PaintCaptureSurface) -> Result<Rect, PaintError> {
    if !surface.css_width.is_finite()
        || !surface.css_height.is_finite()
        || surface.css_width <= 0.0
        || surface.css_height <= 0.0
    {
        return Err(PaintError::InvalidCaptureSurfaceDimensions {
            width: surface.css_width,
            height: surface.css_height,
        });
    }

    let scale = surface.device_scale;
    if !scale.is_finite() || scale <= 0.0 {
        return Err(PaintError::InvalidCaptureDeviceScale {
            device_scale: scale,
        });
    }

    let width = (f64::from(surface.css_width) * f64::from(scale)).ceil();
    let height = (f64::from(surface.css_height) * f64::from(scale)).ceil();
    Ok(Rect::new(0.0, 0.0, width, height))
}

fn validate_dimensions(surface: PaintCaptureSurface) -> Result<RasterBufferLayout, PaintError> {
    let bounds = capture_bounds(surface)?;
    let (width, height) = (bounds.width(), bounds.height());
    check_backend_size(width, height)?;
    let width = width as u32;
    let height = height as u32;
    let byte_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(PaintError::BufferLengthOverflow { width, height })?;

    Ok(RasterBufferLayout {
        width,
        height,
        byte_len,
    })
}

fn paint_canvas(scene: &mut impl PaintScene, canvas_color: PaintColor, bounds: Rect) {
    // Vello clears the target to transparent before drawing. A transparent
    // source-over fill would add a blend operation to every tile.
    if canvas_color.alpha == 0.0 {
        return;
    }
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        to_backend_color(canvas_color),
        None,
        &bounds,
        anyrender::AntiAliasing::Enabled,
    );
}

pub(crate) struct RasterPaintResources<'a> {
    pub(crate) cache: Option<&'a mut RasterCache>,
    #[cfg(feature = "molio")]
    viewport: bool,
    pub(crate) fill_rounded_borders: bool,
    remaining_bytes: usize,
}

fn remaining_raster_bytes(remaining: usize, bytes: usize) -> Result<usize, PaintError> {
    remaining
        .checked_sub(bytes)
        .ok_or_else(|| PaintError::TransientRasterBudgetExceeded {
            required_bytes: (MAX_TRANSIENT_RASTER_BYTES - remaining).saturating_add(bytes),
            max_bytes: MAX_TRANSIENT_RASTER_BYTES,
        })
}

impl RasterPaintResources<'_> {
    fn new(surface_bytes: usize) -> Self {
        Self {
            cache: None,
            #[cfg(feature = "molio")]
            viewport: false,
            fill_rounded_borders: false,
            remaining_bytes: MAX_TRANSIENT_RASTER_BYTES.saturating_sub(surface_bytes),
        }
    }

    fn check_budget(&self, bytes: usize) -> Result<(), PaintError> {
        remaining_raster_bytes(self.remaining_bytes, bytes).map(|_| ())
    }

    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<(), PaintError> {
        self.remaining_bytes = remaining_raster_bytes(self.remaining_bytes, bytes)?;
        Ok(())
    }
}

#[cfg(feature = "pdf")]
pub(crate) fn record_fragment(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    output: Rect,
) -> Result<anyrender::Scene, PaintError> {
    let mut scene = anyrender::Scene::new();
    let mut resources = RasterPaintResources::new(0);
    paint_fragment(
        &mut scene,
        snapshot,
        fragment,
        1.0,
        output,
        output,
        &mut resources,
    )?;
    Ok(scene)
}

pub(crate) fn paint_svg_image(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    image: &PaintSvgImage,
    scale: f64,
    input: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let rasterized = resources
        .cache
        .as_mut()
        .is_some_and(|cache| cache.paint(scene, snapshot, image, scale, input));
    if !rasterized && let Some(svg) = crate::scene::svg_image_snapshot(snapshot, image) {
        paint_fragment_stream(scene, &svg, &svg.fragments, scale, input, resources)?;
    }
    Ok(())
}
struct PaintScope {
    start: usize,
    input: Rect,
    // A clip narrows pixel demand without shrinking the filter input.
    images: Rect,
    folded_clips: usize,
}

// Clip a blend once at the group boundary. A clip path on every drawing
// operation would multiply edge coverage, and a surrounding clip layer
// would hide the backdrop. Multiple antialiased edges need separate masks.
fn blend_output_clip(
    group: &PaintFragment,
    clips: &[PaintScope],
    fragments: &[PaintFragment],
    scale: f64,
) -> Option<Rect> {
    let PaintFragment::PushLayer {
        clip,
        transform,
        filters,
        composite: moli_layout::PaintCompositeMode::SrcOver,
        ..
    } = group
    else {
        return None;
    };
    if !filters.is_empty() {
        return None;
    }
    let mut fractional = false;
    let mut rectangle = |shape: &moli_layout::PaintShape, transform| {
        let moli_layout::PaintShape::Rect(rect) = shape else {
            return None;
        };
        let device = device_transform(transform, scale);
        let [_, b, c, _, _, _] = device.as_coeffs();
        if b != 0. || c != 0. {
            return None;
        }
        let bounds = device.transform_rect_bbox(crate::geometry::to_backend_rect(*rect)?);
        if bounds != bounds.round() {
            if fractional {
                return None;
            }
            fractional = true;
        }
        Some(bounds)
    };
    let mut bounds = rectangle(clip, *transform)?;
    for scope in clips {
        let PaintFragment::PushClip { shape, transform } = &fragments[scope.start] else {
            return None;
        };
        bounds = bounds.intersect(rectangle(shape, *transform)?);
    }
    Some(bounds)
}

pub(crate) fn paint_fragment_stream(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scale: f64,
    output: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    paint_fragment_stream_with_images(scene, snapshot, fragments, scale, output, output, resources)
}

fn paint_fragment_stream_with_images(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scale: f64,
    output: Rect,
    image_output: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    // Each open scope contributes its clip or effect and the region
    // required by its children, including input beyond a filter's output.
    let mut layers = Vec::<PaintScope>::new();
    let mut index = 0usize;
    while index < fragments.len() {
        let fragment = &fragments[index];
        let (input, images) = layers
            .last()
            .map_or((output, image_output), |scope| (scope.input, scope.images));
        let mut backend = None;
        let mut isolated_filter = None;
        if let PaintFragment::PushLayer { filters, clip, .. } = fragment
            && !filters.is_empty()
        {
            let bounds =
                crate::geometry::to_backend_rect_allow_empty(clip.bounds()).unwrap_or_default();
            // The layer clip constrains the output. The filter region must also
            // contain the source, e.g. a shadow cast by an offscreen element.
            let region = filter_input_bounds(bounds, filters, Affine::IDENTITY);
            backend = crate::scene::backend_filter(filters, region);
            if backend.is_none() {
                let [filter] = filters.as_ref() else {
                    return Err(PaintError::UnsupportedFilterChain);
                };
                isolated_filter = Some(filter);
            }
        }
        let Some(filter) = isolated_filter else {
            // Vello's clip *layer* isolates its children. At either edge of
            // a blending group, move just the enclosing clips to the source
            // side so they constrain coverage without hiding the backdrop.
            let pop = matches!(fragment, PaintFragment::PopLayer)
                .then(|| layers.pop().expect("validated paint scope"));
            let boundary = pop
                .as_ref()
                .map_or(fragment, |scope| &fragments[scope.start]);
            let mut first_clip = layers.len();
            if matches!(boundary, PaintFragment::PushLayer { blend_mode, .. }
                if *blend_mode != moli_layout::PaintBlendMode::Normal)
            {
                while first_clip > 0
                    && matches!(
                        fragments[layers[first_clip - 1].start],
                        PaintFragment::PushClip { .. }
                    )
                {
                    if pop.as_ref().is_none_or(|scope| scope.folded_clips == 0) {
                        scene.pop_layer();
                    }
                    first_clip -= 1;
                }
            }
            let mut folded_clips = 0;
            if first_clip < layers.len()
                && let PaintFragment::PushLayer {
                    opacity,
                    blend_mode,
                    composite,
                    ..
                } = fragment
                && let Some(bounds) =
                    blend_output_clip(fragment, &layers[first_clip..], fragments, scale)
            {
                scene.push_layer(
                    peniko::Fill::NonZero,
                    to_backend_blend_mode(*blend_mode, *composite),
                    sanitize_unit(*opacity),
                    Affine::IDENTITY,
                    &bounds,
                    None,
                    None,
                );
                folded_clips = layers.len() - first_clip;
                first_clip = layers.len();
            } else if let PaintFragment::PushLayer {
                opacity,
                blend_mode,
                composite,
                clip,
                transform,
                ..
            } = fragment
            {
                scene.push_layer(
                    peniko::Fill::NonZero,
                    to_backend_blend_mode(*blend_mode, *composite),
                    sanitize_unit(*opacity),
                    device_transform(*transform, scale),
                    &to_backend_shape(clip),
                    backend.map(Arc::new),
                    None,
                );
            } else if let PaintFragment::Backdrop {
                filters,
                transform,
                clip,
                ancestor_layers,
            } = fragment
            {
                // Logical clip scopes folded into a blend are no longer
                // physical layers. Never sample beyond the specified root.
                let folded: usize = layers
                    .iter()
                    .rev()
                    .take(*ancestor_layers)
                    .map(|scope| scope.folded_clips)
                    .sum();
                let transform = device_transform(*transform, scale);
                let graph = crate::scene::backdrop_filter(
                    filters,
                    ancestor_layers.saturating_sub(folded),
                    crate::geometry::to_backend_rect_allow_empty(clip.bounds()).unwrap_or_default(),
                    transform,
                )
                .ok_or(PaintError::UnsupportedBackdropFilter)?;
                // Only the sampled image is clipped to the rounded border.
                scene.push_layer(
                    peniko::Fill::NonZero,
                    peniko::BlendMode::default(),
                    1.0,
                    transform,
                    &to_backend_shape(clip),
                    None,
                    Some(Arc::new(graph)),
                );
                scene.pop_layer();
            } else {
                let region = match fragment {
                    PaintFragment::Image(_)
                    | PaintFragment::Border {
                        fallback_for: Some(_),
                        ..
                    } => images,
                    PaintFragment::Tiles(tiles)
                        if matches!(tiles.source, moli_layout::PaintTileSource::Image(..)) =>
                    {
                        images
                    }
                    _ => input,
                };
                paint_fragment(scene, snapshot, fragment, scale, output, region, resources)?;
            }
            for clip in &layers[first_clip..] {
                paint_fragment(
                    scene,
                    snapshot,
                    &fragments[clip.start],
                    scale,
                    output,
                    input,
                    resources,
                )?;
            }
            match fragment {
                PaintFragment::PushLayer {
                    filters, transform, ..
                } if !filters.is_empty() => {
                    let transform = device_transform(*transform, scale);
                    let source = |output| filter_input_bounds(output, filters, transform);
                    layers.push(PaintScope {
                        start: index,
                        input: source(input),
                        images: source(images),
                        folded_clips,
                    });
                }
                PaintFragment::PushLayer {
                    clip: shape,
                    transform,
                    ..
                }
                | PaintFragment::PushClip { shape, transform } => {
                    let visible = crate::geometry::to_backend_rect_allow_empty(shape.bounds())
                        .map(|rect| device_transform(*transform, scale).transform_rect_bbox(rect))
                        .filter(|rect| rect.is_finite())
                        .map_or(images, |bounds| images.intersect(bounds.expand()));
                    layers.push(PaintScope {
                        start: index,
                        input,
                        images: visible,
                        folded_clips,
                    });
                }
                _ => {}
            }
            index += 1;
            continue;
        };

        let end = matching_layer_pop(fragments, index);
        let PaintFragment::PushLayer {
            opacity,
            blend_mode,
            composite,
            clip,
            transform,
            ..
        } = fragment
        else {
            unreachable!("isolated filters are represented by PushLayer")
        };

        let subtree = &fragments[index + 1..end];
        index = end + 1;
        let transform = device_transform(*transform, scale);
        let clip = to_backend_shape(clip);
        let filtered = if let PaintFilter::SvgGraph(graph) = filter {
            let plan = FilterPlan::new(graph, input, transform)?;
            resources.check_budget(plan.required_bytes)?;
            let clip =
                crate::geometry::to_backend_rect(graph.region()).map(|rect| (rect, transform));
            let source = plan
                .source
                .map(|area| raster_filter_source(snapshot, subtree, scale, area, clip, resources))
                .transpose()?;
            svg_filter::evaluate(graph, plan, source, transform)
        } else {
            // Pointwise color filters only need the layer's visible region.
            let bounds = transform
                .transform_rect_bbox(clip.bounding_box())
                .intersect(input);
            let Some(area) = FilterArea::new(bounds)? else {
                continue;
            };
            let mut image = raster_filter_source(snapshot, subtree, scale, area, None, resources)?;
            apply_software_color_filter(Arc::make_mut(&mut image.rgba).as_mut_slice(), filter);
            Some(image)
        };
        let Some(filtered) = filtered else { continue };

        scene.push_layer(
            peniko::Fill::NonZero,
            to_backend_blend_mode(*blend_mode, *composite),
            sanitize_unit(*opacity),
            transform,
            &clip,
            None,
            None,
        );
        let image = ImageBrush {
            image: ImageData {
                data: Blob::new(filtered.rgba),
                format: ImageFormat::Rgba8,
                alpha_type: ImageAlphaType::Alpha,
                width: filtered.area.layout.width,
                height: filtered.area.layout.height,
            },
            sampler: ImageSampler {
                x_extend: Extend::Pad,
                y_extend: Extend::Pad,
                quality: ImageQuality::Low,
                alpha: 1.0,
            },
        };
        scene.draw_image(image.as_ref(), Affine::translate(filtered.area.origin()));
        scene.pop_layer();
    }
    Ok(())
}

fn raster_filter_source(
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scale: f64,
    area: FilterArea,
    clip: Option<(Rect, Affine)>,
    resources: &mut RasterPaintResources,
) -> Result<FilterImage, PaintError> {
    let remaining_bytes = resources.remaining_bytes;
    resources.reserve(area.layout.byte_len)?;
    let translated;
    let fragments = if area.origin() == peniko::kurbo::Vec2::ZERO {
        fragments
    } else {
        let translation = Affine::translate(-area.origin() / scale);
        translated = fragments
            .iter()
            .cloned()
            .map(|mut fragment| {
                translate_fragment(&mut fragment, translation);
                fragment
            })
            .collect::<Vec<_>>();
        &translated
    };
    let mut rgba = Vec::new();
    let mut result = Ok(());
    VelloCpuImageRenderer::new(area.layout.width, area.layout.height).render_to_vec(
        |scene| {
            if let Some((clip, transform)) = clip {
                scene.push_clip_layer(
                    peniko::Fill::NonZero,
                    Affine::translate(-area.origin()) * transform,
                    &clip,
                );
            }
            result = paint_fragment_stream(
                scene,
                snapshot,
                fragments,
                scale,
                area.layout.bounds(),
                resources,
            );
            if result.is_err() {
                scene.reset();
            } else {
                if clip.is_some() {
                    scene.pop_layer();
                }
                result = resources.check_budget(scene.filter_memory_bytes());
                if result.is_err() {
                    scene.reset();
                }
            }
        },
        &mut rgba,
    );
    // The source renderer and its shadow commands are gone before evaluating
    // and recording the filter result in the parent scene.
    resources.remaining_bytes = remaining_bytes;
    result?;
    unpremultiply::<false>(&mut rgba);
    Ok(FilterImage {
        area,
        rgba: Arc::new(rgba),
    })
}

fn matching_layer_pop(fragments: &[PaintFragment], push_index: usize) -> usize {
    let mut depth = 0usize;
    for (index, fragment) in fragments.iter().enumerate().skip(push_index) {
        match fragment {
            PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. } => depth += 1,
            PaintFragment::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    unreachable!("paint stream validation rejects unclosed layers")
}
