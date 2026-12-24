//! Reuse whole device rows only when the translated paint over their overlap
//! is identical. The scroll offset proposes a translation, never proves it.

use super::{
    Damage, PaintFragment, PaintShape, PaintSnapshot, PaintTransform2D, RasterBufferLayout, Rect,
    device_transform, to_backend_rect,
};
use moli_layout::{PaintBrush, PaintColor};
use std::ops::Range;

#[cfg(test)]
mod tests;

/// Copy `source` rows from the previous frame to `destination` in the current
/// frame, then repaint `damage` using the current, unmodified device transform.
#[derive(Debug)]
pub struct RasterScroll {
    pub source: Range<u32>,
    pub destination: u32,
    pub damage: Vec<Range<u32>>,
}

/// Check a vertical translation of a device-aligned viewport. Content that
/// enters or exits outside the overlap need not be present in both snapshots.
/// Clips, effects, glyphs and sampled resources need separate coverage proofs.
pub fn raster_scroll(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Option<RasterScroll> {
    let surface = current.surface;
    let scale = f64::from(surface.device_scale);
    let start = f64::from(previous.viewport_scroll.y) * scale;
    let end = f64::from(current.viewport_scroll.y) * scale;
    let shift = start - end;
    if shift == 0.
        || shift.abs() >= f64::from(layout.height)
        || start.fract() != 0.
        || end.fract() != 0.
        || previous.viewport_scroll.x != current.viewport_scroll.x
        || previous.viewport != current.viewport
        || previous.surface != surface
        || previous.viewport_to_surface != PaintTransform2D::IDENTITY
        || current.viewport_to_surface != PaintTransform2D::IDENTITY
        || previous.raster_crop.is_some()
        || current.raster_crop.is_some()
        || previous.canvas_color != current.canvas_color
        || f64::from(surface.css_width) * scale != f64::from(layout.width)
        || f64::from(surface.css_height) * scale != f64::from(layout.height)
    {
        return None;
    }

    let up = (-shift).max(0.) as u32;
    let down = shift.max(0.) as u32;
    let overlap = Rect::new(
        0.,
        f64::from(down),
        f64::from(layout.width),
        f64::from(layout.height - up),
    );
    let exposed = if up > 0 {
        layout.height - up..layout.height
    } else {
        0..down
    };
    let mut damage = Damage {
        layout,
        scale: 1.,
        rows: std::iter::once(exposed).collect(),
    };
    let mut before = previous.fragments.iter();
    let mut after = current.fragments.iter();
    loop {
        let old = next_fill(&mut before, scale, shift, overlap, &mut damage).ok()?;
        let new = next_fill(&mut after, scale, 0., overlap, &mut damage).ok()?;
        match (old, new) {
            (None, None) => break,
            (Some(a), Some(b)) => {
                if a != b {
                    // A stationary header, sticky control or concurrent edit.
                    // Repaint both the copied imprint and the actual output.
                    damage.add(a.0, PaintTransform2D::IDENTITY)?;
                    damage.add(b.0, PaintTransform2D::IDENTITY)?;
                }
            }
            (Some((rect, _)), None) | (None, Some((rect, _))) => {
                // A fixed overlay can lie entirely outside the overlap in
                // just one frame. Replay every unmatched footprint.
                damage.add(rect, PaintTransform2D::IDENTITY)?;
            }
        }
    }
    if damage.rows.iter().map(Range::len).sum::<usize>() * 2 >= layout.height as usize {
        return None;
    }
    Some(RasterScroll {
        source: up..layout.height - down,
        destination: down,
        damage: damage.rows,
    })
}

fn next_fill(
    stream: &mut std::slice::Iter<'_, PaintFragment>,
    scale: f64,
    shift: f64,
    overlap: Rect,
    damage: &mut Damage,
) -> Result<Option<(Rect, PaintColor)>, ()> {
    for command in stream {
        let PaintFragment::Fill {
            shape,
            brush: PaintBrush::Solid(color),
            transform,
            ..
        } = command
        else {
            return Err(());
        };
        let [1., 0., 0., 1., x, y] = transform.coefficients else {
            return Err(());
        };
        let rect = match shape {
            PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. } => {
                to_backend_rect(*rect).ok_or(())?
            }
            PaintShape::Path(_) => return Err(()),
        };
        // Rect fills use analytic coverage. Avoid fractional edge coverage
        // and cancellation at coordinates beyond exact backend precision.
        if [x, y, rect.x0, rect.y0, rect.x1, rect.y1].iter().any(|v| {
            let px = v * scale;
            px.fract() != 0. || px.abs() > 65_536.
        }) {
            return Err(());
        }
        let bounds = device_transform(*transform, scale).transform_rect_bbox(rect)
            + peniko::kurbo::Vec2::new(0., shift);
        if color.alpha != 1. || matches!(shape, PaintShape::RoundedRect { .. }) {
            // Curves (including scrollbar thumbs) and translucent rectangles
            // can round differently on full vs partially covered Vello tiles.
            // Replay their copied footprint and current output in place.
            damage.add(bounds, PaintTransform2D::IDENTITY).ok_or(())?;
            continue;
        }
        let visible = bounds.intersect(overlap);
        if !visible.is_zero_area() {
            return Ok(Some((visible, *color)));
        }
    }
    Ok(None)
}
