//! Conservative device bounds shared by damage analysis and recording.

use super::{PaintFragment, PaintSnapshot, Rect, device_transform};
use crate::geometry::to_backend_rect;
use moli_layout::{PaintShape, PaintTransform2D};
use std::ops::Range;

/// Include the antialiasing fringe around transformed edges.
pub(super) fn coverage_rows(bounds: Rect) -> Range<u32> {
    if bounds.is_zero_area() {
        return 0..0;
    }
    (bounds.y0.floor() - 2.) as u32..(bounds.y1.ceil() + 2.) as u32
}

pub(super) fn clip_bounds(
    snapshot: &PaintSnapshot,
    shape: &PaintShape,
    transform: PaintTransform2D,
) -> Option<Rect> {
    let (PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. }) = shape else {
        return None;
    };
    device_bounds(snapshot, to_backend_rect(*rect)?, transform)
}

fn device_bounds(
    snapshot: &PaintSnapshot,
    rect: Rect,
    transform: PaintTransform2D,
) -> Option<Rect> {
    let scale = f64::from(snapshot.surface.device_scale);
    let bounds = if transform == PaintTransform2D::IDENTITY {
        Rect::new(
            rect.x0 * scale,
            rect.y0 * scale,
            rect.x1 * scale,
            rect.y1 * scale,
        )
    } else {
        device_transform(transform, scale).transform_rect_bbox(rect)
    };
    (transform.is_finite() && bounds.is_finite()).then_some(bounds)
}

// The same geometry is used to invalidate a changed draw, to cull the
// recording and to repair the footprints of untranslatable scroll content.
// None means the command must be kept unless a containing clip bounds it.
pub(super) fn draw_bounds(snapshot: &PaintSnapshot, fragment: &PaintFragment) -> Option<Rect> {
    let grid = snapshot.pixel_grid();
    let (rect, transform) = match fragment {
        PaintFragment::Fill {
            shape, transform, ..
        } => return clip_bounds(snapshot, shape, *transform),
        PaintFragment::Border {
            rect, transform, ..
        } => (to_backend_rect(grid.snap_rect(*rect)?)?, *transform),
        PaintFragment::Image(image) => (
            to_backend_rect(grid.snap_rect(image.destination)?)?,
            image.transform,
        ),
        PaintFragment::BoxShadow(shadow) => {
            let bounds =
                super::shadows::box_shadow_bounds(shadow, snapshot.surface.device_scale.into());
            return bounds.is_finite().then_some(bounds);
        }
        PaintFragment::TextDecoration(line) => {
            // A zero-width, zero-thickness or transparent line has no ink.
            // Reserve None for commands whose coverage we cannot determine.
            let Some(bounds) = crate::scene::text_decoration_bounds(line) else {
                return Some(Rect::ZERO);
            };
            (bounds, line.transform)
        }
        PaintFragment::SvgImage(image) => {
            let (svg, transform) = crate::scene::positioned_svg_image(snapshot, image)?;
            if !svg.clips_viewport() {
                return None;
            }
            let size = svg.size();
            (
                Rect::new(0., 0., size.width.into(), size.height.into()),
                transform,
            )
        }
        PaintFragment::Tiles(tiles) => (
            crate::scene::tiles::grid_coverage(tiles.grid, grid)?,
            tiles.transform,
        ),
        _ => return None,
    };
    device_bounds(snapshot, rect, transform)
}
