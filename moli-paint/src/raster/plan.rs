//! A validated viewport transition. Only the last successful frame may be
//! used as the source, regardless of the number of skipped publications.

use super::{
    PaintError, PaintSnapshot, RasterBufferLayout, RasterCache, RasterPaintResources,
    RasterPixelFormat, TILE_SIZE, damage, render_runs, validated_snapshot_layout,
};
use std::ops::Range;

/// Describes which pixels to retain, which to repaint and which bands to publish.
/// The snapshot, coverage and coordinate system stay together until rendering.
pub struct ViewportPlan<'a> {
    snapshot: &'a PaintSnapshot,
    layout: RasterBufferLayout,
    filter_depth: usize,
    repaint: Vec<Range<u32>>,
    shift: i32,
}

impl<'a> ViewportPlan<'a> {
    pub fn new(
        previous: Option<&PaintSnapshot>,
        snapshot: &'a PaintSnapshot,
    ) -> Result<Self, PaintError> {
        let (layout, filter_depth) = validated_snapshot_layout(snapshot)?;
        let (repaint, shift) = match previous {
            None => (std::iter::once(0..layout.height).collect(), 0),
            Some(old) => {
                let (damage, shift) = damage::transition(old, snapshot, layout);
                // One alignment decision for copying, rasterization and publication.
                let rows = aligned_rows(damage, layout.height, filter_depth);
                (rows, if filter_depth == 0 { shift } else { 0 })
            }
        };
        Ok(Self {
            snapshot,
            layout,
            filter_depth,
            repaint,
            shift,
        })
    }

    pub(super) fn from_rows(
        snapshot: &'a PaintSnapshot,
        rows: &[Range<u32>],
    ) -> Result<Self, PaintError> {
        let (layout, filter_depth) = validated_snapshot_layout(snapshot)?;
        let repaint = aligned_rows(rows.to_vec(), layout.height, filter_depth);
        Ok(Self {
            snapshot,
            layout,
            filter_depth,
            repaint,
            shift: 0,
        })
    }

    pub fn layout(&self) -> RasterBufferLayout {
        self.layout
    }

    pub fn repaint_rows(&self) -> &[Range<u32>] {
        &self.repaint
    }

    pub fn scrolls(&self) -> bool {
        self.shift != 0
    }

    /// A moved row is dirty for the reader even if the CPU did not repaint it.
    pub fn changed_rows(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        self.scrolls()
            .then_some(0..self.layout.height)
            .into_iter()
            .chain(self.repaint.iter().filter(|_| !self.scrolls()).cloned())
    }

    /// Restore only gaps in the repaint. In-place moves visit gaps from the
    /// far end of the shift, so no destination clobbers a later source.
    /// For an unshifted frame the caller supplies the stale bands of its slot.
    pub(super) fn restore(
        &self,
        pixels: &mut [u8],
        source: Option<&[u8]>,
        stale: impl Iterator<Item = Range<u32>>,
    ) -> u32 {
        if self.shift == 0 && source.is_none() {
            return 0;
        }
        let mut copied = 0;
        let mut restore = |range: Range<u32>| {
            let last = self.repaint.len();
            for i in 0..=last {
                let i = if self.shift > 0 { last - i } else { i };
                let start = if i == 0 { 0 } else { self.repaint[i - 1].end };
                let end = self.repaint.get(i).map_or(self.layout.height, |r| r.start);
                let dst = start.max(range.start)..end.min(range.end);
                if dst.is_empty() {
                    continue;
                }
                let src = dst.start.strict_add_signed(-self.shift)
                    ..dst.end.strict_add_signed(-self.shift);
                let from = self.layout.byte_range(&src);
                let to = self.layout.byte_range(&dst);
                if let Some(source) = source {
                    pixels[to].copy_from_slice(&source[from]);
                } else {
                    pixels.copy_within(from, to.start);
                }
                copied += dst.end - dst.start;
            }
        };
        if self.scrolls() {
            restore(0..self.layout.height);
        } else {
            stale.for_each(restore);
        }
        copied
    }

    /// Restore retained pixels and paint the remainder. A missing source means
    /// the previous frame is already in the destination. Publish only on success.
    /// Returns the numbers of rasterized and copied device rows, respectively.
    pub fn render_into(
        &self,
        cache: &mut RasterCache,
        pixels: &mut [u8],
        format: RasterPixelFormat,
        source: Option<&[u8]>,
        stale: impl Iterator<Item = Range<u32>>,
    ) -> Result<(u32, u32), PaintError> {
        self.layout.check_pixels(pixels)?;
        if let Some(previous) = source {
            self.layout.check_pixels(previous)?;
        }
        let copied = self.restore(pixels, source, stale);
        let rendered = self.paint(cache, pixels, format)?;
        Ok((rendered, copied))
    }

    pub(super) fn paint(
        &self,
        cache: &mut RasterCache,
        pixels: &mut [u8],
        format: RasterPixelFormat,
    ) -> Result<u32, PaintError> {
        let Self {
            snapshot,
            layout,
            filter_depth,
            repaint: ref rows,
            ..
        } = *self;
        if rows.is_empty() {
            return Ok(0);
        }
        // A partial recording does not observe a representative set of
        // text runs. Keep shadow promotion tied to complete repaints.
        let whole = rows.len() == 1 && rows[0] == (0..layout.height);
        if whole {
            cache.text_shadows.begin_frame(snapshot, layout);
        }
        let mut resources = cache.resources(layout.byte_len);
        resources.retain_text_shadows = whole;
        let mut paint = |resources: &mut RasterPaintResources<'_>| {
            render_runs(
                snapshot,
                layout,
                filter_depth,
                pixels,
                rows,
                Some(format),
                resources,
            )
        };
        match paint(&mut resources) {
            Err(PaintError::ImageBudget | PaintError::TransientRasterBudgetExceeded { .. })
                if whole && cache.text_shadows.used_bitmap() =>
            {
                // Retry a complete repaint without persistent bitmaps.
                paint(&mut RasterCache::default().resources(layout.byte_len))
            }
            result => result,
        }
    }
}

// Damage already owns a sorted run list. Round it exactly once, in place,
// so copying, Vello and the reader agree even across a tile boundary.
fn aligned_rows(mut rows: Vec<Range<u32>>, height: u32, filter_depth: usize) -> Vec<Range<u32>> {
    rows.retain_mut(|row| {
        row.end = row.end.min(height);
        if row.start >= row.end {
            return false;
        }
        row.start = row.start / TILE_SIZE * TILE_SIZE;
        row.end = (row.end.div_ceil(TILE_SIZE) * TILE_SIZE).min(height);
        true
    });
    if filter_depth > 0 && !rows.is_empty() {
        rows.truncate(1);
        rows[0] = 0..height;
    } else {
        rows.dedup_by(|next, prior| {
            if prior.end < next.start || next.end < prior.start {
                return false;
            }
            prior.start = prior.start.min(next.start);
            prior.end = prior.end.max(next.end);
            true
        });
    }
    rows
}
