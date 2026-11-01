// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Vello CPU pixel rendering, RGBA readback and bounded software-filter surfaces.

mod backdrop;
mod filters;
mod shadows;
#[cfg(test)]
mod tests;

#[cfg(feature = "molio")]
use crate::geometry::to_backend_rect;
use crate::geometry::{device_transform, to_backend_shape};
use crate::scene::{paint_fragment, sanitize_unit, to_backend_blend_mode, to_backend_color};
use crate::validation::{PaintStreamMetrics, validate_fragment_stream};
use crate::{PaintError, RasterImage};
use anyrender::ImageRenderer;
use anyrender::PaintScene;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use backdrop::{BackdropCache, StreamMode};
use filters::{apply_software_color_filter, is_software_color_filter};
use moli_layout::{PaintCaptureSurface, PaintColor, PaintDiagnostic, PaintFragment, PaintSnapshot};
use peniko::kurbo::{Affine, Rect};
use peniko::{
    Blob, Extend, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
    ImageSampler,
};
#[cfg(feature = "molio")]
use std::ops::Range;
use std::sync::Arc;

/// Maximum estimated RGBA bytes simultaneously owned by the output and nested
/// filter surfaces in one raster call.
pub const MAX_TRANSIENT_RASTER_BYTES: usize = 256 * 1024 * 1024;

/// The device-pixel dimensions and storage size of a tightly packed 32-bit target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasterBufferLayout {
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
}

/// The channel order of a caller's straight-alpha pixel buffer.
#[derive(Clone, Copy)]
pub enum RasterPixelFormat {
    Rgba8,
    Bgra8,
}

/// Raster pixels plus diagnostics for effects the raster backend degraded.
#[derive(Clone, Debug, PartialEq)]
pub struct RasterOutput {
    pub image: RasterImage,
    /// Backend-side fallbacks, in addition to `PaintSnapshot::diagnostics`.
    pub diagnostics: Vec<PaintDiagnostic>,
}

/// Read-only inputs shared by the final pass and backdrop captures.
struct RasterContext<'a> {
    snapshot: &'a PaintSnapshot,
    scale: f64,
    dimensions: RasterBufferLayout,
}

/// Rasterizes an owned snapshot to row-major, straight-alpha RGBA8 pixels with Vello CPU.
pub fn raster_snapshot(snapshot: &PaintSnapshot) -> Result<RasterImage, PaintError> {
    raster_snapshot_with_diagnostics(snapshot).map(|output| output.image)
}

/// Like [`raster_snapshot`], also returning raster-backend diagnostics such as
/// `backdrop-filter-budget-exceeded`.
pub fn raster_snapshot_with_diagnostics(
    snapshot: &PaintSnapshot,
) -> Result<RasterOutput, PaintError> {
    raster_with_budget(snapshot, MAX_TRANSIENT_RASTER_BYTES)
}

fn raster_with_budget(
    snapshot: &PaintSnapshot,
    max_bytes: usize,
) -> Result<RasterOutput, PaintError> {
    let dimensions = validate_dimensions(snapshot.surface)?;
    let stream = validate_fragment_stream(snapshot)?;
    validate_resource_budget_within(dimensions, stream, max_bytes)?;
    let mut rgba = vec![0; dimensions.byte_len];
    let diagnostics = render_snapshot(snapshot, dimensions, &mut rgba, max_bytes);
    unpremultiply::<false>(&mut rgba);
    Ok(RasterOutput {
        image: RasterImage {
            width: dimensions.width,
            height: dimensions.height,
            rgba,
        },
        diagnostics,
    })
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
    validate_resource_budget(dimensions, PaintStreamMetrics::default())?;
    Ok(dimensions)
}

/// Paints directly into the caller's tightly packed pixel buffer.
/// The slice must contain exactly the number of bytes required by the snapshot.
pub fn raster_snapshot_into(
    snapshot: &PaintSnapshot,
    pixels: &mut [u8],
    format: RasterPixelFormat,
) -> Result<RasterBufferLayout, PaintError> {
    let dimensions = validated_snapshot_layout(snapshot)?;
    if pixels.len() != dimensions.byte_len {
        return Err(PaintError::UnexpectedBufferLength {
            expected: dimensions.byte_len,
            actual: pixels.len(),
        });
    }
    let _ = render_snapshot(snapshot, dimensions, pixels, MAX_TRANSIENT_RASTER_BYTES);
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
        || current
            .fragments
            .iter()
            .any(|fragment| matches!(fragment, PaintFragment::BackdropFilter { .. }))
    {
        return full;
    }
    if previous
        .images
        .iter()
        .zip(&current.images)
        .all(|(old, new)| Arc::ptr_eq(&old.image, &new.image))
    {
        return 0..0;
    }
    let scale = f64::from(current.surface.device_scale);
    let grid = current.pixel_grid();
    let mut top = layout.height;
    let mut bottom = 0;
    for fragment in &current.fragments {
        let (id, rect, transform) = match fragment {
            PaintFragment::PushLayer {
                filter: Some(_), ..
            } => return full,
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
        if Arc::ptr_eq(&old.image, &new.image) {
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
    let layout = validated_snapshot_layout(snapshot)?;
    if pixels.len() != layout.byte_len {
        return Err(PaintError::UnexpectedBufferLength {
            expected: layout.byte_len,
            actual: pixels.len(),
        });
    }
    let start = rows.start.min(layout.height);
    let end = rows.end.min(layout.height);
    if start >= end {
        return Ok(layout);
    }
    // Vello CPU rasterizes 4-pixel-high tile rows. Keep the original device
    // alignment so edges take the same coverage path as a full viewport.
    const TILE_HEIGHT: u32 = 4;
    let start = start / TILE_HEIGHT * TILE_HEIGHT;
    let end = (end.div_ceil(TILE_HEIGHT) * TILE_HEIGHT).min(layout.height);
    if (start == 0 && end == layout.height)
        || snapshot.fragments.iter().any(|fragment| {
            matches!(
                fragment,
                PaintFragment::PushLayer {
                    filter: Some(_),
                    ..
                } | PaintFragment::BackdropFilter { .. }
            )
        })
    {
        let _ = render_snapshot(snapshot, layout, pixels, MAX_TRANSIENT_RASTER_BYTES);
        convert_raster_output(pixels, format);
        return Ok(layout);
    }
    let row_bytes = layout.width as usize * 4;
    let target = &mut pixels[start as usize * row_bytes..end as usize * row_bytes];
    let region = RasterBufferLayout {
        width: layout.width,
        height: end - start,
        byte_len: target.len(),
    };
    let mut recording = anyrender::Scene::new();
    let mut shadow_image_bytes = shadows::MAX_RASTER_SHADOW_IMAGE_BYTES;
    paint_fragment_stream(
        &mut recording,
        snapshot,
        &snapshot.fragments,
        f64::from(snapshot.surface.device_scale),
        layout,
        Rect::new(
            0.0,
            f64::from(start),
            f64::from(layout.width),
            f64::from(end),
        ),
        &mut shadow_image_bytes,
    );
    let mut renderer = VelloCpuImageRenderer::new(region.width, region.height);
    renderer.render(
        |scene| {
            paint_canvas(scene, snapshot.canvas_color, region);
            scene.append_scene(recording, Affine::translate((0.0, -f64::from(start))));
        },
        target,
    );
    convert_raster_output(target, format);
    Ok(layout)
}

fn convert_raster_output(pixels: &mut [u8], format: RasterPixelFormat) {
    match format {
        RasterPixelFormat::Rgba8 => unpremultiply::<false>(pixels),
        RasterPixelFormat::Bgra8 => unpremultiply::<true>(pixels),
    }
}

fn validated_snapshot_layout(snapshot: &PaintSnapshot) -> Result<RasterBufferLayout, PaintError> {
    let dimensions = validate_dimensions(snapshot.surface)?;
    validate_resource_budget(dimensions, validate_fragment_stream(snapshot)?)?;
    Ok(dimensions)
}

/// Paints premultiplied RGBA into the supplied pixel buffer and returns any
/// backend fallbacks encountered while resolving backdrops.
fn render_snapshot(
    snapshot: &PaintSnapshot,
    dimensions: RasterBufferLayout,
    pixels: &mut [u8],
    max_bytes: usize,
) -> Vec<PaintDiagnostic> {
    let scale = f64::from(snapshot.surface.device_scale);
    let stream = validate_fragment_stream(snapshot)
        .expect("raster snapshots are validated before they reach the renderer");
    let ctx = RasterContext {
        snapshot,
        scale,
        dimensions,
    };
    let mut diagnostics = Vec::new();
    let mut backdrops = if stream.backdrop_count == 0 {
        BackdropCache::default()
    } else {
        BackdropCache::plan(
            &ctx,
            backdrop_allowance(dimensions, stream, max_bytes),
            &mut diagnostics,
        )
    };
    let output = Rect::new(
        0.0,
        0.0,
        f64::from(dimensions.width),
        f64::from(dimensions.height),
    );

    let mut renderer = VelloCpuImageRenderer::new(dimensions.width, dimensions.height);
    renderer.render(
        |scene| {
            paint_canvas(scene, snapshot.canvas_color, dimensions);
            let mut shadow_image_bytes = shadows::MAX_RASTER_SHADOW_IMAGE_BYTES;
            paint_fragment_stream(
                scene,
                snapshot,
                &snapshot.fragments,
                scale,
                dimensions,
                output,
                &mut shadow_image_bytes,
                0,
                &mut backdrops,
                StreamMode::Final,
            );
        },
        pixels,
    );
    drop(backdrops);
    diagnostics
}

/// Straight-alpha readback used by backdrop captures and tests.
fn unpremultiply_rgba(rgba: &mut [u8]) {
    unpremultiply::<false>(rgba);
}

// Vello's Pixmap stores premultiplied channels; RasterImage and our software
// color filters consume straight-alpha RGBA. Convert at each backend readback.
fn unpremultiply<const BGRA: bool>(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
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
    stream: PaintStreamMetrics,
) -> Result<(), PaintError> {
    validate_resource_budget_within(dimensions, stream, MAX_TRANSIENT_RASTER_BYTES)
}

/// Surfaces owned by the output and nested filters, excluding backdrops.
fn base_surface_bytes(dimensions: RasterBufferLayout, stream: PaintStreamMetrics) -> usize {
    // Backend filters may crop allocations to content bounds, whereas the
    // software color-filter fallback uses a complete surface. Charging every
    // nested filter as a complete surface is conservative and backend-neutral.
    let surface_count = stream.max_filter_depth.saturating_add(1);
    dimensions.byte_len.saturating_mul(surface_count)
}

fn validate_resource_budget_within(
    dimensions: RasterBufferLayout,
    stream: PaintStreamMetrics,
    max_bytes: usize,
) -> Result<(), PaintError> {
    let required_bytes = base_surface_bytes(dimensions, stream);
    if required_bytes > max_bytes {
        return Err(PaintError::TransientRasterBudgetExceeded {
            required_bytes,
            max_bytes,
        });
    }
    Ok(())
}

/// Bytes left for cached backdrop regions. Backdrops degrade instead of
/// failing the capture: regions beyond this allowance are skipped.
///
/// A capture is resolved while the final pass may be inside every nested
/// filter surface, and renders its own full surface plus up to the same
/// filter depth again; blur source, output, expanded pixmap and scratch
/// buffers are charged by the stream metrics.
fn backdrop_allowance(
    dimensions: RasterBufferLayout,
    stream: PaintStreamMetrics,
    max_bytes: usize,
) -> usize {
    let capture = base_surface_bytes(dimensions, stream);
    let blur = stream.max_backdrop_workspace_bytes;
    max_bytes.saturating_sub(
        base_surface_bytes(dimensions, stream)
            .saturating_add(capture)
            .saturating_add(blur),
    )
}

fn validate_dimensions(surface: PaintCaptureSurface) -> Result<RasterBufferLayout, PaintError> {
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
    const MAX_DIMENSION: u32 = u16::MAX as u32;
    if width > f64::from(MAX_DIMENSION) || height > f64::from(MAX_DIMENSION) {
        return Err(PaintError::BackendDimensionLimit {
            width,
            height,
            max_dimension: MAX_DIMENSION,
        });
    }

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

fn paint_canvas(
    scene: &mut impl PaintScene,
    canvas_color: PaintColor,
    dimensions: RasterBufferLayout,
) {
    let canvas = Rect::new(
        0.0,
        0.0,
        f64::from(dimensions.width),
        f64::from(dimensions.height),
    );
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        to_backend_color(canvas_color),
        None,
        &canvas,
    );
}

fn paint_fragment_stream(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scale: f64,
    dimensions: RasterBufferLayout,
    output: Rect,
    shadow_image_bytes: &mut usize,
    base: usize,
    backdrops: &mut BackdropCache,
    mode: StreamMode,
) {
    // Native filters can move offscreen ink into the output. Count their
    // enclosing scope, including layers and clips pushed inside it.
    let mut filter_scope_depth = 0_usize;
    let mut index = 0usize;
    while index < fragments.len() {
        let fragment = &fragments[index];
        if let PaintFragment::BackdropFilter { .. } = fragment {
            let ctx = RasterContext {
                snapshot,
                scale,
                dimensions,
            };
            backdrops.paint(scene, &ctx, base + index, mode);
            index += 1;
            continue;
        }
        if let PaintFragment::BoxShadow(shadow) = fragment
            && shadows::paint_cached_shadow(
                scene,
                shadow,
                scale,
                (filter_scope_depth == 0).then_some(output),
                shadow_image_bytes,
            )
        {
            index += 1;
            continue;
        }
        let isolated_filter = match fragment {
            PaintFragment::PushLayer {
                filter: Some(filter),
                ..
            } if is_software_color_filter(filter) => Some(filter),
            _ => None,
        };
        let Some(filter) = isolated_filter else {
            match fragment {
                PaintFragment::PushLayer {
                    filter: Some(_), ..
                } => filter_scope_depth += 1,
                PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. }
                    if filter_scope_depth > 0 =>
                {
                    filter_scope_depth += 1;
                }
                PaintFragment::PopLayer => {
                    filter_scope_depth = filter_scope_depth.saturating_sub(1);
                }
                _ => {}
            }
            paint_fragment(scene, snapshot, fragment, scale, output);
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

        // Resolve a color-filter subtree into a temporary transparent image,
        // transform its pixels once, then composite it with the layer's normal
        // clip/opacity/blend contract. This surface belongs only to this raster
        // call and is never cached by screenshot or screencast.
        let mut filtered_rgba = Vec::new();
        let mut renderer = VelloCpuImageRenderer::new(dimensions.width, dimensions.height);
        renderer.render_to_vec(
            |filtered_scene| {
                paint_fragment_stream(
                    filtered_scene,
                    snapshot,
                    &fragments[index + 1..end],
                    scale,
                    dimensions,
                    output,
                    shadow_image_bytes,
                    base + index + 1,
                    backdrops,
                    mode,
                );
            },
            &mut filtered_rgba,
        );
        unpremultiply::<false>(&mut filtered_rgba);
        apply_software_color_filter(&mut filtered_rgba, filter);

        let clip = to_backend_shape(clip);
        scene.push_layer(
            to_backend_blend_mode(*blend_mode, *composite),
            sanitize_unit(*opacity),
            device_transform(*transform, scale),
            &clip,
            None,
            None,
        );
        let image = ImageBrush {
            image: ImageData {
                data: Blob::new(Arc::new(filtered_rgba)),
                format: ImageFormat::Rgba8,
                alpha_type: ImageAlphaType::Alpha,
                width: dimensions.width,
                height: dimensions.height,
            },
            sampler: ImageSampler {
                x_extend: Extend::Pad,
                y_extend: Extend::Pad,
                quality: ImageQuality::Low,
                alpha: 1.0,
            },
        };
        scene.draw_image(image.as_ref(), Affine::IDENTITY);
        scene.pop_layer();
        index = end + 1;
    }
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
