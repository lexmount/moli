//! Device-pixel damage between two complete viewport snapshots.

use super::{PaintFragment, PaintSnapshot, RasterBufferLayout, Rect, device_transform};
use crate::geometry::to_backend_rect;
use moli_layout::{PaintPixelGrid, PaintShape, PaintTransform2D};
use std::ops::Range;

#[cfg(test)]
mod tests;

/// The smallest single row range enclosing all damage, or `0..0` if unchanged.
pub fn raster_damage_rows(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Range<u32> {
    let rows = raster_damage_ranges(previous, current, layout);
    match (rows.first(), rows.last()) {
        (Some(first), Some(last)) => first.start..last.end,
        _ => 0..0,
    }
}

/// Sorted, non-overlapping full-width device-pixel rows to repaint. Changes
/// outside the supported paint commands invalidate the entire viewport.
pub fn raster_damage_ranges(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Vec<Range<u32>> {
    if layout.height == 0 {
        return Vec::new();
    }
    local_damage(previous, current, layout)
        .unwrap_or_else(|| std::iter::once(0..layout.height).collect())
}

fn local_damage(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Option<Vec<Range<u32>>> {
    if previous.viewport != current.viewport
        || previous.surface != current.surface
        || previous.viewport_to_surface != current.viewport_to_surface
        || previous.raster_crop.is_some()
        || current.raster_crop.is_some()
        || previous.canvas_color != current.canvas_color
        || previous.fonts != current.fonts
        || previous.svg_images != current.svg_images
        || previous.images.len() != current.images.len()
    {
        return None;
    }
    let same_images = previous
        .images
        .iter()
        .zip(&current.images)
        .all(|(old, new)| old.same_source(new));
    let mut old = previous.fragments.as_slice();
    let mut new = current.fragments.as_slice();
    let mut damage = Damage {
        layout,
        scale: current.surface.device_scale.into(),
        rows: Vec::new(),
    };
    let grid = current.pixel_grid();
    // The two streams advance across matching scope boundaries together.
    // Retain the innermost known clip, never a guessed text or path bound.
    let mut clips = Vec::new();
    let mut nonlocal = false;
    let mut changed = !same_images;
    while !old.is_empty() || !new.is_empty() {
        if let ([a, rest_a @ ..], [b, rest_b @ ..]) = (old, new)
            && a == b
        {
            match b {
                PaintFragment::Backdrop { .. } => nonlocal = true,
                PaintFragment::PushLayer { filters, .. } => {
                    nonlocal |= !filters.is_empty();
                    clips.push(clips.last().copied().flatten());
                }
                PaintFragment::PushClip { shape, transform } => {
                    let clip = match shape {
                        PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. } => {
                            Some((*rect, *transform))
                        }
                        PaintShape::Path(_) => clips.last().copied().flatten(),
                    };
                    clips.push(clip);
                }
                PaintFragment::PopLayer => {
                    clips.pop()?;
                }
                _ if !same_images => damage.image(previous, current, b)?,
                _ => {}
            }
            old = rest_a;
            new = rest_b;
            continue;
        }

        // A stable glyph run between two independently edited backgrounds
        // still aligns even when the insertion and removal counts cancel.
        changed = true;
        let clip = clips.last().copied().flatten();
        let a = draw_count(old);
        let b = draw_count(new);
        if a == b {
            // With no directly bounded draw on either side, try a single
            // clipped change. Scope changes are never local records.
            let count = a.max(1);
            for (a, b) in old.get(..count)?.iter().zip(new.get(..count)?) {
                if a != b {
                    damage.record(a, grid, clip)?;
                    damage.record(b, grid, clip)?;
                } else if !same_images {
                    damage.image(previous, current, b)?;
                }
            }
            old = &old[count..];
            new = &new[count..];
        } else {
            // Revisit the stable suffix to account for image source changes.
            let suffix = old[..a]
                .iter()
                .rev()
                .zip(new[..b].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            for item in old[..a - suffix].iter().chain(&new[..b - suffix]) {
                damage.record(item, grid, clip)?;
            }
            old = &old[a - suffix..];
            new = &new[b - suffix..];
        }
    }
    // An offscreen source may cast a filtered shadow into the viewport.
    if !clips.is_empty() || nonlocal && changed {
        return None;
    }
    Some(damage.rows)
}

fn draw_count(fragments: &[PaintFragment]) -> usize {
    fragments
        .iter()
        .take_while(|fragment| {
            matches!(
                fragment,
                PaintFragment::Fill {
                    shape: PaintShape::Rect(_) | PaintShape::RoundedRect { .. },
                    ..
                } | PaintFragment::Border { .. }
                    | PaintFragment::Image(_)
                    | PaintFragment::BoxShadow(_)
                    | PaintFragment::TextDecoration(_)
            )
        })
        .count()
}

// Bound the number of raster submissions. Image budget pressure can also
// require a separate recording per run to fit the smaller decode windows.
const MAX_RUNS: usize = 4;

struct Damage {
    layout: RasterBufferLayout,
    scale: f64,
    rows: Vec<Range<u32>>,
}

impl Damage {
    fn record(
        &mut self,
        fragment: &PaintFragment,
        grid: PaintPixelGrid,
        clip: Option<(moli_layout::PaintRect, PaintTransform2D)>,
    ) -> Option<()> {
        let (rect, transform) = match fragment {
            PaintFragment::Fill {
                shape: PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. },
                transform,
                ..
            } => (*rect, *transform),
            PaintFragment::Border {
                rect, transform, ..
            } => (grid.snap_rect(*rect)?, *transform),
            PaintFragment::Image(image) => (grid.snap_rect(image.destination)?, image.transform),
            PaintFragment::BoxShadow(shadow) => {
                // The mask extent already includes the device transform and blur.
                let bounds = super::box_shadow_bounds(shadow, self.scale);
                if bounds == Rect::ZERO {
                    return Some(());
                }
                return self.add_device(bounds);
            }
            PaintFragment::TextDecoration(line) => {
                let Some(bounds) = crate::scene::text_decoration_bounds(line) else {
                    return Some(());
                };
                return self.add(bounds, line.transform);
            }
            PaintFragment::GlyphRun(_)
            | PaintFragment::TextShadow(_)
            | PaintFragment::Stroke(_)
            | PaintFragment::Fill { .. } => clip?,
            _ => return None,
        };
        self.add(to_backend_rect(rect)?, transform)
    }

    fn image(
        &mut self,
        previous: &PaintSnapshot,
        current: &PaintSnapshot,
        fragment: &PaintFragment,
    ) -> Option<()> {
        let grid = current.pixel_grid();
        let (id, rect, transform) = match fragment {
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
                _ => return Some(()),
            },
            _ => return Some(()),
        };
        if previous.image(id)?.same_source(current.image(id)?) {
            return Some(());
        }
        self.add(rect?, transform)
    }

    fn add(&mut self, rect: Rect, transform: PaintTransform2D) -> Option<()> {
        if !transform.is_finite() {
            return None;
        }
        self.add_device(device_transform(transform, self.scale).transform_rect_bbox(rect))
    }

    fn add_device(&mut self, bounds: Rect) -> Option<()> {
        if !bounds.is_finite() {
            return None;
        }
        // Widen to include the antialiasing fringe at transformed edges.
        if bounds.x1 > -2.0 && bounds.x0 < f64::from(self.layout.width) + 2.0 {
            let first = (bounds.y0.floor() - 2.0) as u32;
            let end = ((bounds.y1.ceil() + 2.0) as u32).min(self.layout.height);
            if first < end {
                self.include(first..end);
            }
        }
        Some(())
    }

    // Keep storage proportional to disjoint row spans. Thousands of fills
    // can change on the same rows, often in reverse paint order.
    fn include(&mut self, mut span: Range<u32>) {
        let first = self.rows.partition_point(|r| r.end < span.start);
        let overlaps = self.rows[first..].partition_point(|r| r.start <= span.end);
        if overlaps == 0 {
            self.rows.insert(first, span);
            if self.rows.len() > MAX_RUNS {
                let closest = (1..self.rows.len())
                    .min_by_key(|&i| self.rows[i].start - self.rows[i - 1].end)
                    .unwrap();
                let right = self.rows.remove(closest);
                self.rows[closest - 1].end = right.end;
            }
        } else {
            span.start = span.start.min(self.rows[first].start);
            span.end = span.end.max(self.rows[first + overlaps - 1].end);
            self.rows[first] = span;
            if overlaps > 1 {
                self.rows.drain(first + 1..first + overlaps);
            }
        }
    }
}
