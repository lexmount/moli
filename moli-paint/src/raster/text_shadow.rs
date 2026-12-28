//! Retained text shadows for a continuously repainted viewport.

use std::sync::Arc;

use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::{
    PaintCaptureSurface, PaintGlyphRun, PaintSnapshot, PaintTextShadow, PaintViewport,
};
use peniko::{
    Blob, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
    kurbo::{Affine, Rect},
};

use super::{RasterBufferLayout, RasterPaintResources};
use crate::scene::paint_text_shadow;

const MAX_ENTRIES: usize = 64;
const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SURFACE_BYTES: usize = 16 * 1024 * 1024;
const MAX_GLYPHS: usize = 128;

#[derive(Default)]
pub(super) struct ShadowCache {
    viewport: Option<(PaintViewport, RasterBufferLayout)>,
    entries: Vec<Entry>,
    bytes: usize,
    prepared_this_frame: bool,
}

struct Entry {
    // Snapshot font indices are local. Identify the actual face as well.
    font: (u64, u32),
    shadow: PaintTextShadow,
    seen: bool,
    state: State,
}

impl Entry {
    fn matches(&self, font: (u64, u32), shadow: &PaintTextShadow) -> bool {
        let cached = &self.shadow.run;
        let run = &shadow.run;
        self.font == font
            && self.shadow.color == shadow.color
            && self.shadow.offset == shadow.offset
            && self.shadow.blur_radius == shadow.blur_radius
            && cached.font == run.font
            && cached.font_size == run.font_size
            && cached.color == run.color
            && cached.glyph_skew_radians == run.glyph_skew_radians
            && cached.glyph_embolden == run.glyph_embolden
            && cached.transform == run.transform
            && cached.normalized_coords == run.normalized_coords
            && cached.glyphs == run.glyphs
    }
}

enum State {
    Observing(u8),
    Ready(Bitmap),
    Uncached,
}

struct Bitmap {
    brush: ImageBrush,
    position: Affine,
}

impl ShadowCache {
    #[cfg(test)]
    pub(super) fn bitmap_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.state, State::Ready(_)))
            .count()
    }

    pub(super) fn used_bitmap(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.seen && matches!(entry.state, State::Ready(_)))
    }

    pub(super) fn begin_frame(&mut self, snapshot: &PaintSnapshot, layout: RasterBufferLayout) {
        let viewport = (layout.byte_len <= MAX_SURFACE_BYTES
            && snapshot.surface == PaintCaptureSurface::for_viewport(snapshot.viewport))
        .then_some((snapshot.viewport, layout));
        if viewport != self.viewport {
            self.entries.clear();
            self.viewport = viewport;
        }
        self.prepared_this_frame = false;
        self.bytes = 0;
        self.entries.retain_mut(|entry| {
            if !std::mem::take(&mut entry.seen) {
                return false;
            }
            if let State::Ready(bitmap) = &entry.state {
                self.bytes += bitmap.bytes();
            }
            true
        });
    }

    fn lookup(
        &mut self,
        snapshot: &PaintSnapshot,
        shadow: &PaintTextShadow,
        output: Rect,
        scale: f64,
        remaining: usize,
    ) -> Option<&Bitmap> {
        let (viewport, layout) = self.viewport?;
        if viewport != snapshot.viewport
            || output != layout.bounds()
            || scale != f64::from(viewport.device_pixel_ratio)
            || shadow.run.glyphs.len() > MAX_GLYPHS
            || shadow.run.normalized_coords.len() > MAX_GLYPHS
            || shadow
                .run
                .text
                .as_ref()
                .is_some_and(|text| text.clusters.len() > MAX_GLYPHS)
        {
            return None;
        }
        let face = &snapshot.font(shadow.run.font)?.font;
        let font = (face.data.id(), face.index);
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.matches(font, shadow))
        else {
            if self.entries.len() < MAX_ENTRIES {
                // Shadows draw only glyph fills. Skip paragraph strings, cluster
                // maps and strokes even when copying a new cache entry.
                let run = PaintGlyphRun {
                    glyphs: shadow.run.glyphs.clone(),
                    normalized_coords: shadow.run.normalized_coords.clone(),
                    text: None,
                    stroke: None,
                    ..shadow.run
                };
                self.entries.push(Entry {
                    font,
                    shadow: PaintTextShadow { run, ..*shadow },
                    seen: true,
                    state: State::Observing(1),
                });
            }
            return None;
        };
        let entry = &mut self.entries[index];
        let first = !std::mem::replace(&mut entry.seen, true);
        if first && let State::Observing(count) = &mut entry.state {
            // Avoid paying for transient glyph positions. Limit cold work to
            // one stable shadow per frame, even on a page full of labels.
            if *count < 3 {
                *count += 1;
            } else if !self.prepared_this_frame
                && layout.byte_len < remaining
                && self.bytes < MAX_CACHE_BYTES
            {
                self.prepared_this_frame = true;
                entry.state = match Bitmap::render(
                    snapshot,
                    shadow,
                    layout,
                    scale,
                    remaining - layout.byte_len,
                    MAX_CACHE_BYTES - self.bytes,
                ) {
                    Some(bitmap) => {
                        self.bytes += bitmap.bytes();
                        State::Ready(bitmap)
                    }
                    None => State::Uncached,
                };
            }
        }
        match &entry.state {
            State::Ready(bitmap) => Some(bitmap),
            _ => None,
        }
    }
}

impl RasterPaintResources<'_> {
    pub(crate) fn draw_cached_shadow(
        &mut self,
        scene: &mut impl PaintScene,
        snapshot: &PaintSnapshot,
        shadow: &PaintTextShadow,
        scale: f64,
        output: Rect,
    ) -> bool {
        if !self.retain_text_shadows || shadow.blur_radius <= 0.0 || shadow.color.alpha <= 0.0 {
            return false;
        }
        let Some(cache) = self.cache.as_deref_mut() else {
            return false;
        };
        let Some(bitmap) =
            cache
                .text_shadows
                .lookup(snapshot, shadow, output, scale, self.remaining_bytes)
        else {
            return false;
        };
        let Some(remaining) = self.remaining_bytes.checked_sub(bitmap.bytes()) else {
            return false;
        };
        self.remaining_bytes = remaining;
        scene.draw_image(bitmap.brush.as_ref(), bitmap.position);
        true
    }
}

impl Bitmap {
    fn bytes(&self) -> usize {
        self.brush.image.data.len()
    }

    fn render(
        snapshot: &PaintSnapshot,
        shadow: &PaintTextShadow,
        layout: RasterBufferLayout,
        scale: f64,
        remaining: usize,
        limit: usize,
    ) -> Option<Self> {
        // Use the original device origin, clipping and blur pyramid. Moving
        // the glyphs to a guessed ink box before filtering can change edges.
        let mut rgba = vec![0; layout.byte_len];
        let mut fits = true;
        VelloCpuImageRenderer::new(layout.width, layout.height).render(
            |scene| {
                paint_text_shadow(scene, snapshot, shadow, scale);
                if scene.filter_memory_bytes() > remaining {
                    fits = false;
                    scene.reset();
                }
            },
            &mut rgba,
        );
        if !fits {
            return None;
        }
        // Keep just the final, premultiplied ink, including the blur fringe.
        let width = layout.width as usize;
        let (mut left, mut right, mut top, mut bottom) = (width, 0, layout.height as usize, 0);
        for (y, row) in rgba.as_chunks::<4>().0.chunks_exact(width).enumerate() {
            if let Some(x) = row.iter().position(|pixel| pixel[3] != 0) {
                left = left.min(x);
                right = right.max(1 + row.iter().rposition(|pixel| pixel[3] != 0)?);
                top = top.min(y);
                bottom = y + 1;
            }
        }
        if left >= right {
            return None;
        }
        let bytes = (right - left) * (bottom - top) * 4;
        if bytes > limit.min(remaining) {
            return None;
        }
        let mut data = Vec::with_capacity(bytes);
        for y in top..bottom {
            data.extend_from_slice(&rgba[(y * width + left) * 4..(y * width + right) * 4]);
        }
        let brush = ImageBrush::new(ImageData {
            data: Blob::new(Arc::new(data)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        })
        .with_quality(ImageQuality::Low);
        Some(Self {
            brush,
            position: Affine::translate((left as f64, top as f64)),
        })
    }
}
