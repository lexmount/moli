//! Device-pixel damage between two complete viewport snapshots.

use super::coverage::{clip_bounds, coverage_rows, draw_bounds};
use super::{PaintFragment, PaintSnapshot, RasterBufferLayout, Rect};
use std::ops::Range;

mod scroll;
#[cfg(test)]
mod tests;

/// The smallest single row range enclosing all damage, or `0..0` if unchanged.
pub fn raster_damage_rows(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Range<u32> {
    let rows = repaint_ranges(previous, current, layout);
    match (rows.first(), rows.last()) {
        (Some(first), Some(last)) => first.start..last.end,
        _ => 0..0,
    }
}

/// Sorted, non-overlapping full-width device-pixel rows to repaint. Changes
/// outside the supported paint commands invalidate the entire viewport.
fn repaint_ranges(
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

pub(super) fn transition(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> (Vec<Range<u32>>, i32) {
    if previous.viewport_scroll.y != current.viewport_scroll.y
        && compatible(previous, current)
        && let Some(update) = scroll::translated_rows(previous, current, layout)
    {
        return update;
    }
    (repaint_ranges(previous, current, layout), 0)
}

fn compatible(previous: &PaintSnapshot, current: &PaintSnapshot) -> bool {
    previous.viewport == current.viewport
        && previous.surface == current.surface
        && previous.viewport_to_surface == current.viewport_to_surface
        && previous.raster_crop.is_none()
        && current.raster_crop.is_none()
        && previous.canvas_color == current.canvas_color
}

fn local_damage(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    layout: RasterBufferLayout,
) -> Option<Vec<Range<u32>>> {
    if !compatible(previous, current)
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
    let mut damage = Damage::new(layout);
    let mut scopes = Vec::new();
    let mut scope = Scope::default();
    let mut nonlocal = false;
    let mut changed = !same_images;
    while !old.is_empty() || !new.is_empty() {
        // Consume the common prefix once. Most frames differ in only a
        // few draws, so only search for an alignment point after an edit.
        if let ([a, rest_a @ ..], [b, rest_b @ ..]) = (old, new)
            && bounded_draw(a)
            && a == b
        {
            if scope.changed || (!same_images && source_changed(previous, current, b)?) {
                damage.record(current, b, scope.clip)?;
            }
            old = rest_a;
            new = rest_b;
            continue;
        }
        // Between anchors, align a stable suffix across insertions/removals.
        let (a, b) = (draw_count(old), draw_count(new));
        if a != b {
            let suffix = old[..a]
                .iter()
                .rev()
                .zip(new[..b].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            for draw in old[..a - suffix].iter().chain(&new[..b - suffix]) {
                damage.record(current, draw, scope.clip)?;
            }
            old = &old[a - suffix..];
            new = &new[b - suffix..];
            changed = true;
            continue;
        }
        for (before, after) in old[..a].iter().zip(&new[..b]) {
            if scope.changed || before != after {
                changed = true;
                damage.record(previous, before, scope.clip)?;
                damage.record(current, after, scope.clip)?;
            } else if !same_images && source_changed(previous, current, after)? {
                damage.record(current, after, scope.clip)?;
            }
        }
        old = &old[a..];
        new = &new[b..];
        if old.is_empty() && new.is_empty() {
            break;
        }
        let (before, rest_a) = old.split_first()?;
        let (after, rest_b) = new.split_first()?;
        let different = before != after;
        changed |= different;
        match after {
            PaintFragment::PushClip { shape, transform } if !different => {
                scopes.push(scope);
                scope.clip = clip_bounds(current, shape, *transform).or(scope.clip);
            }
            PaintFragment::PushLayer {
                filters,
                clip,
                transform,
                ..
            } => {
                // A changed group affects the output of all its descendants,
                // including otherwise equal records. Its clip can be the whole
                // viewport. Bound the actual draws whenever possible.
                if different && !(local_layer(before) && local_layer(after)) {
                    return None;
                }
                nonlocal |= !filters.is_empty();
                scopes.push(scope);
                scope.changed |= different;
                let bounds = clip_bounds(current, clip, *transform);
                let common = if !different {
                    bounds
                } else if let PaintFragment::PushLayer {
                    clip, transform, ..
                } = before
                {
                    bounds
                        .zip(clip_bounds(previous, clip, *transform))
                        .map(|(a, b)| a.union(b))
                } else {
                    return None;
                };
                scope.clip = common.or(scope.clip);
            }
            PaintFragment::PopLayer if !different => scope = scopes.pop()?,
            PaintFragment::Backdrop { .. } if !different => nonlocal = true,
            // An unchanged glyph run is an alignment anchor between edited
            // backgrounds. A changed run needs a real clip, never a guessed
            // text box that could exclude overhanging ink or its shadow.
            _ if unbounded_draw(before) && unbounded_draw(after) => {
                if different || scope.changed {
                    damage.add(scope.clip?);
                }
            }
            _ => return None,
        }
        old = rest_a;
        new = rest_b;
    }
    // An offscreen source may cast a filtered shadow into the viewport.
    if !scopes.is_empty() || nonlocal && changed {
        return None;
    }
    Some(damage.rows)
}

#[derive(Clone, Copy, Default)]
struct Scope {
    changed: bool,
    clip: Option<Rect>,
}

fn local_layer(fragment: &PaintFragment) -> bool {
    matches!(fragment, PaintFragment::PushLayer {
        filters, blend_mode: moli_layout::PaintBlendMode::Normal,
        composite: moli_layout::PaintCompositeMode::SrcOver, ..
    } if filters.is_empty())
}

fn unbounded_draw(item: &PaintFragment) -> bool {
    matches!(
        item,
        PaintFragment::GlyphRun(_)
            | PaintFragment::TextShadow(_)
            | PaintFragment::Stroke(_)
            | PaintFragment::Fill {
                shape: moli_layout::PaintShape::Path(_),
                ..
            }
    )
}

fn bounded_draw(item: &PaintFragment) -> bool {
    matches!(
        item,
        PaintFragment::Fill {
            shape: moli_layout::PaintShape::Rect(_) | moli_layout::PaintShape::RoundedRect { .. },
            ..
        } | PaintFragment::Image(_)
            | PaintFragment::Border { .. }
            | PaintFragment::Tiles(_)
            | PaintFragment::TextDecoration(_)
            | PaintFragment::BoxShadow(_)
            | PaintFragment::SvgImage(_)
    )
}

fn draw_count(fragments: &[PaintFragment]) -> usize {
    fragments
        .iter()
        .take_while(|item| bounded_draw(item))
        .count()
}

fn source_changed(
    previous: &PaintSnapshot,
    current: &PaintSnapshot,
    fragment: &PaintFragment,
) -> Option<bool> {
    let id = match fragment {
        PaintFragment::Border {
            fallback_for: Some(id),
            ..
        } => *id,
        PaintFragment::Image(image) => image.image,
        PaintFragment::Tiles(tiles) => match tiles.source {
            moli_layout::PaintTileSource::Image(id, _) => id,
            _ => return Some(false),
        },
        _ => return Some(false),
    };
    Some(!previous.image(id)?.same_source(current.image(id)?))
}

// Bound the number of raster submissions. Image budget pressure can also
// require a separate recording per run to fit the smaller decode windows.
const MAX_RUNS: usize = 4;

/// Device rows missing from a retained viewport buffer. This uses the same
/// bounded union as draw damage. A long-lived reader can cost an extra copy
/// when gaps coalesce, but cannot grow an unbounded history of frames.
pub struct Damage {
    layout: RasterBufferLayout,
    rows: Vec<Range<u32>>,
}

impl Damage {
    fn new(layout: RasterBufferLayout) -> Self {
        Self {
            layout,
            rows: Vec::new(),
        }
    }

    /// Uninitialized storage, or a buffer left incomplete by a failed write.
    pub fn full(layout: RasterBufferLayout) -> Self {
        Self {
            layout,
            rows: std::iter::once(0..layout.height).collect(),
        }
    }

    pub fn is_current(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn rows(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        self.rows.iter().cloned()
    }

    /// The buffer now contains the complete frame.
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// This buffer did not receive the committed update. Scrolls invalidate
    /// moved rows as well as the exposed strip.
    pub fn accumulate(&mut self, plan: &super::ViewportPlan<'_>) {
        debug_assert_eq!(self.layout, plan.layout());
        for rows in plan.changed_rows() {
            self.include(rows);
        }
    }

    fn record(
        &mut self,
        snapshot: &PaintSnapshot,
        draw: &PaintFragment,
        clip: Option<Rect>,
    ) -> Option<()> {
        self.add(draw_bounds(snapshot, draw).or(clip)?);
        Some(())
    }

    fn add(&mut self, bounds: Rect) {
        // Widen to include the antialiasing fringe at transformed edges.
        if bounds.x1 > -2.0 && bounds.x0 < f64::from(self.layout.width) + 2.0 {
            let mut rows = coverage_rows(bounds);
            rows.end = rows.end.min(self.layout.height);
            if !rows.is_empty() {
                self.include(rows);
            }
        }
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
