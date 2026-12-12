//! Conservative device-pixel ink bounds for a pointwise filter's source.

use anyrender_vello_cpu::GlyphMeasurer;
use moli_layout::{
    PaintBrush, PaintFilter, PaintFragment, PaintShape, PaintSnapshot, PaintTileSource,
};
use peniko::kurbo::{Affine, Rect, Shape};

use super::{filters::is_software_color_filter, shadows::box_shadow_bounds};
use crate::{
    geometry::{device_transform, finite_nonnegative, to_backend_path, to_backend_rect},
    scene::{glyph_ink_bounds, text_decoration_bounds, tiles::grid_coverage},
};

pub(super) fn color_filter_source_bounds(
    snapshot: &PaintSnapshot,
    fragments: &[PaintFragment],
    scale: f64,
    requested: Rect,
) -> Rect {
    let requested = requested.expand();
    let mut clip = requested;
    let mut clips = Vec::new();
    let mut ink: Option<Rect> = None;
    let mut glyphs = None;
    for fragment in fragments {
        let extent = match fragment {
            PaintFragment::PushLayer {
                filter: Some(filter),
                ..
            } if !is_software_color_filter(filter)
                || matches!(filter, PaintFilter::SvgGraph(_)) =>
            {
                // Native filters and SVG graphs can depend on the surface's sampling window.
                return requested;
            }
            PaintFragment::TextShadow(_) | PaintFragment::SvgImage(_) => return requested,
            PaintFragment::Tiles(tiles) if matches!(tiles.source, PaintTileSource::Svg(..)) => {
                return requested;
            }
            PaintFragment::PushLayer {
                clip: shape,
                transform,
                ..
            }
            | PaintFragment::PushClip { shape, transform } => {
                clips.push(clip);
                if let Some(extent) = shape_bounds(shape)
                    .and_then(|bounds| transformed(bounds, device_transform(*transform, scale)))
                {
                    clip = clip.intersect(extent);
                }
                continue;
            }
            PaintFragment::PopLayer => {
                clip = clips.pop().expect("validated clip scope");
                continue;
            }
            _ => primitive_bounds(snapshot, fragment, scale, &mut glyphs).unwrap_or(clip),
        };
        let visible = clip.intersect(extent);
        if visible.is_zero_area() {
            continue;
        }
        let combined = ink.map_or(visible, |ink| ink.union(visible));
        if combined.expand() == requested {
            return requested;
        }
        ink = Some(combined);
    }

    // Keep an empty source's original extent for layers with destructive compositing.
    ink.unwrap_or(requested)
}

fn primitive_bounds(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    scale: f64,
    glyphs: &mut Option<GlyphMeasurer>,
) -> Option<Rect> {
    let (bounds, transform) = match fragment {
        PaintFragment::Fill {
            brush: PaintBrush::Solid(color),
            ..
        } if color.alpha <= 0.0 => {
            return Some(Rect::ZERO);
        }
        PaintFragment::Fill {
            shape, transform, ..
        } => (shape_bounds(shape)?, *transform),
        PaintFragment::Stroke(stroke) => {
            let width = finite_nonnegative(stroke.width);
            if width == 0.0 || stroke.color.alpha <= 0.0 {
                return Some(Rect::ZERO);
            }
            let path = to_backend_path(&stroke.path);
            let outset = f64::from(width) * f64::from(stroke.miter_limit.max(1.0));
            (
                path.bounding_box().inflate(outset, outset),
                stroke.transform,
            )
        }
        PaintFragment::Border {
            rect, transform, ..
        } => (
            to_backend_rect(snapshot.pixel_grid().snap_rect(*rect)?)?,
            *transform,
        ),
        PaintFragment::BoxShadow(shadow) => {
            return transformed(box_shadow_bounds(shadow, scale), Affine::IDENTITY);
        }
        PaintFragment::TextDecoration(decoration) => (
            text_decoration_bounds(decoration).unwrap_or(Rect::ZERO),
            decoration.transform,
        ),
        PaintFragment::GlyphRun(run) => {
            let bounds = glyph_ink_bounds(snapshot, run, scale, glyphs)?;
            return transformed(bounds, Affine::IDENTITY);
        }
        PaintFragment::Image(image) => (
            to_backend_rect(snapshot.pixel_grid().snap_rect(image.destination)?)?,
            image.transform,
        ),
        PaintFragment::Tiles(tiles) => (
            grid_coverage(tiles.grid, snapshot.pixel_grid())?,
            tiles.transform,
        ),
        _ => return None,
    };
    transformed(bounds, device_transform(transform, scale))
}

fn shape_bounds(shape: &PaintShape) -> Option<Rect> {
    match shape {
        PaintShape::Path(path) => Some(to_backend_path(path).bounding_box()),
        PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. } => to_backend_rect(*rect),
    }
}

fn transformed(bounds: Rect, transform: Affine) -> Option<Rect> {
    if !bounds.is_finite() {
        return None;
    }
    if bounds.is_zero_area() {
        return Some(Rect::ZERO);
    }
    let [a, b, c, d, x, y] = transform.as_coeffs();
    let max_x = bounds.x0.abs().max(bounds.x1.abs());
    let max_y = bounds.y0.abs().max(bounds.y1.abs());
    let rounding =
        (a.abs().max(b.abs()) * max_x + c.abs().max(d.abs()) * max_y + x.abs().max(y.abs()))
            * (4.0 * f64::from(f32::EPSILON));
    // Include antialiasing and the backend's device-coordinate rounding.
    let padding = 2.0 + rounding;
    let extent = transform
        .transform_rect_bbox(bounds)
        .inflate(padding, padding);
    extent.is_finite().then_some(extent)
}
