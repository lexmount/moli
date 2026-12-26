//! A root scroll offset suggests a translation. Prove coverage in both
//! snapshots before moving any pixels. Everything else must be repainted.

use super::{
    Damage, PaintFragment, PaintSnapshot, RasterBufferLayout, Rect, clip_bounds, draw_bounds,
    local_layer,
};
use crate::geometry::to_backend_rect;
use moli_layout::{PaintBrush, PaintColor, PaintShape, PaintTransform2D};
use peniko::kurbo::Vec2;
use std::ops::Range;

#[cfg(test)]
mod tests;

pub(super) fn translated_rows(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Option<(Vec<Range<u32>>, i32)> {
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
        || current.viewport_to_surface != PaintTransform2D::IDENTITY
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
    let mut damage = Damage::new(layout);
    damage.include(if up > 0 {
        layout.height - up..layout.height
    } else {
        0..down
    });
    let mut before = Draws::new(previous, shift);
    let mut after = Draws::new(current, 0.);
    loop {
        let a = before.next(overlap, &mut damage).ok()?;
        let b = after.next(overlap, &mut damage).ok()?;
        if a.is_none() && b.is_none() {
            break;
        }
        if a != b {
            // Stationary overlays, concurrent edits and a different number
            // of visible commands can all leave a translated imprint.
            for (rect, _) in a.into_iter().chain(b) {
                damage.add(rect);
            }
        }
    }
    // At high coverage copying the overlap loses its advantage. Let ordinary
    // damage decide, e.g. for a viewport filled with fixed-position content.
    (damage.rows.iter().map(Range::len).sum::<usize>() * 2 < layout.height as usize)
        .then_some((damage.rows, shift as i32))
}

struct Draws<'a> {
    snapshot: &'a PaintSnapshot,
    commands: std::slice::Iter<'a, PaintFragment>,
    shift: Vec2,
    clips: Vec<Option<Rect>>,
}

impl<'a> Draws<'a> {
    fn new(snapshot: &'a PaintSnapshot, dy: f64) -> Self {
        Self {
            snapshot,
            commands: snapshot.fragments.iter(),
            shift: Vec2::new(0., dy),
            clips: Vec::new(),
        }
    }

    fn next(
        &mut self,
        overlap: Rect,
        damage: &mut Damage,
    ) -> Result<Option<(Rect, PaintColor)>, ()> {
        for cmd in self.commands.by_ref() {
            let clip = self.clips.last().copied().flatten();
            match cmd {
                PaintFragment::PushLayer { .. } if !local_layer(cmd) => return Err(()),
                PaintFragment::PushClip { shape, transform }
                | PaintFragment::PushLayer {
                    clip: shape,
                    transform,
                    ..
                } => {
                    self.clips
                        .push(clip_bounds(self.snapshot, shape, *transform).or(clip));
                }
                PaintFragment::Backdrop { .. } => return Err(()),
                PaintFragment::PopLayer => {
                    self.clips.pop().ok_or(())?;
                }
                _ => {
                    let bounds = draw_bounds(self.snapshot, cmd).or(clip).ok_or(())? + self.shift;
                    if self.clips.is_empty()
                        && let Some(color) =
                            exact_fill(cmd, self.snapshot.surface.device_scale.into())
                    {
                        let visible = bounds.intersect(overlap);
                        if !visible.is_zero_area() {
                            return Ok(Some((visible, color)));
                        }
                    } else {
                        // Never shift sampled images, clip edges or fractional
                        // coverage. Repaint the old and new footprints instead.
                        damage.add(bounds);
                    }
                }
            }
        }
        self.clips.is_empty().then_some(None).ok_or(())
    }
}

// Vello rounds partially covered tiles differently for curves and alpha.
// Only opaque rectangles on the exact device grid are invariant under shifts.
fn exact_fill(cmd: &PaintFragment, scale: f64) -> Option<PaintColor> {
    let PaintFragment::Fill {
        shape: PaintShape::Rect(rect),
        brush: PaintBrush::Solid(color),
        transform,
        ..
    } = cmd
    else {
        return None;
    };
    let [1., 0., 0., 1., x, y] = transform.coefficients else {
        return None;
    };
    let rect = to_backend_rect(*rect)?;
    (color.alpha == 1.
        && [x, y, rect.x0, rect.y0, rect.x1, rect.y1].iter().all(|v| {
            let px = v * scale;
            px.fract() == 0. && px.abs() <= 65_536.
        }))
    .then_some(*color)
}
