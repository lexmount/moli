//! A single isolated foreground over an opaque, unchanged viewport. Capture
//! both inputs in their original device coordinates, before unpremultiplying.
//! Reuse is decided from two complete snapshots, never from an element ID.

use std::sync::Weak;

use moli_layout::{PaintBlendMode, PaintCompositeMode, PaintShape};

use super::*;

const MAX_PLANE_BYTES: usize = 16 * 1024 * 1024;

/// A pair of immutable BGRA planes for one viewport subscription. Only the
/// foreground is premultiplied. The backdrop must be completely opaque.
pub struct ViewportLayer {
    last: Weak<PaintSnapshot>,
    background: Vec<u8>,
    foreground: ImageBrush,
    clip: Rect,
    opacity: f32,
    rows: Range<usize>,
    columns: Range<usize>,
    stride: usize,
    split: Split,
}

// A later frame may animate a smaller suffix. It must not move the
// previously captured pixels as a unit if its split no longer agrees.
#[derive(PartialEq, Clone, Copy)]
struct Split {
    index: usize,
    isolated: bool,
}

struct Change {
    split: Split,
    delta: [isize; 2],
    clip: Rect,
    opacity: f32,
}

impl Change {
    // Layout tightens the group clip to its content. The entire nonzero
    // pixel footprint must still be inside the clip at every sample.
    fn covers(&self, columns: &Range<usize>, rows: &Range<usize>) -> bool {
        self.clip.x0 <= columns.start as f64
            && self.clip.x1 >= columns.end as f64
            && self.clip.y0 <= rows.start as f64
            && self.clip.y1 >= rows.end as f64
    }

    fn between(old: &PaintSnapshot, new: &PaintSnapshot) -> Option<Self> {
        if old.fragments.len() != new.fragments.len()
            || old.surface != new.surface
            || old.viewport != new.viewport
            || old.viewport_to_surface != new.viewport_to_surface
            || old.raster_crop.is_some()
            || new.raster_crop.is_some()
            || old.canvas_color != new.canvas_color
            || new.canvas_color.alpha != 1.0
            || !new.images.is_empty()
            || !new.svg_images.is_empty()
            || old.fonts != new.fonts
        {
            return None;
        }
        match new.fragments.last()? {
            PaintFragment::PopLayer
                if matches!(old.fragments.last(), Some(PaintFragment::PopLayer)) => {}
            PaintFragment::Fill { .. } if old.fragments.last() != new.fragments.last() => {
                let index = old
                    .fragments
                    .iter()
                    .zip(&new.fragments)
                    .position(|(a, b)| a != b)?;
                // Direct source-over draws can only be flattened before
                // compositing if the pixels they cover are fully opaque.
                let delta = translation(old, new, index..new.fragments.len())?;
                return Some(Self {
                    split: Split {
                        index,
                        isolated: false,
                    },
                    clip: capture_bounds(new.surface).ok()?,
                    delta,
                    opacity: 1.,
                });
            }
            _ => return None,
        }
        let group = new
            .fragments
            .iter()
            .position(|f| matches!(f, PaintFragment::PushLayer { .. }))?;
        let (prefix, suffix) = new.fragments.split_at(group);
        if old.fragments[..group] != *prefix {
            return None;
        }
        let PaintFragment::PushLayer { opacity: prior, .. } = &old.fragments[group] else {
            return None;
        };
        let PaintFragment::PushLayer {
            opacity,
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(rect),
            transform,
            filters,
        } = &suffix[0]
        else {
            return None;
        };
        if !filters.is_empty() || !transform.is_finite() || !(0.0..1.0).contains(opacity) {
            return None;
        }
        let [1.0, 0.0, 0.0, 1.0, _, _] = transform.coefficients else {
            return None;
        };
        let scale = f64::from(new.surface.device_scale);
        let clip = device_transform(*transform, scale)
            .transform_rect_bbox(crate::geometry::to_backend_rect(*rect)?);
        if !clip.is_finite() {
            return None;
        }
        let body = group + 1..new.fragments.len() - 1;
        let delta = if old.fragments[body.clone()] == new.fragments[body.clone()] {
            if opacity == prior {
                return None;
            }
            [0; 2]
        } else {
            translation(old, new, body)?
        };
        Some(Self {
            split: Split {
                index: group,
                isolated: true,
            },
            delta,
            clip,
            opacity: *opacity,
        })
    }
}

// Only translate solid rectangles on an exact device grid. Path coverage,
// glyph hinting and clip intersections need not be translation invariant.
fn translation(old: &PaintSnapshot, new: &PaintSnapshot, body: Range<usize>) -> Option<[isize; 2]> {
    use moli_layout::PaintBrush;
    let scale = f64::from(new.surface.device_scale);
    let output = capture_bounds(new.surface).ok()?;
    let rect = |fragment: &PaintFragment| {
        let PaintFragment::Fill {
            shape: PaintShape::Rect(rect),
            brush: PaintBrush::Solid(color),
            transform,
            ..
        } = fragment
        else {
            return None;
        };
        let [1., 0., 0., 1., x, y] = transform.coefficients else {
            return None;
        };
        if color.alpha != 1. {
            return None;
        }
        let local = crate::geometry::to_backend_rect(*rect)?;
        let bounds = device_transform(*transform, scale).transform_rect_bbox(local);
        // Reject cancellation of large local offsets and fractional
        // coordinates even when the bounding box happens to round to a pixel.
        if [local.x0, local.x1, local.y0, local.y1, x, y]
            .into_iter()
            .any(|v| {
                let value = v * scale;
                !value.is_finite() || value.abs() > 65536. || value.fract() != 0.
            })
            || bounds.intersect(output) != bounds
        {
            return None;
        }
        Some((bounds, *color))
    };
    let mut delta = None;
    for index in body {
        let (before, old_color) = rect(&old.fragments[index])?;
        let (after, color) = rect(&new.fragments[index])?;
        let shift = [
            (after.x0 - before.x0) as isize,
            (after.y0 - before.y0) as isize,
        ];
        if color != old_color
            || before.size() != after.size()
            || shift == [0; 2]
            || delta.is_some_and(|d| d != shift)
        {
            return None;
        }
        delta = Some(shift);
    }
    delta
}

// Refuse any operation reading outside its own plane. In particular, a clip
// crossing the split or a backdrop read invalidates the entire decomposition.
fn independent(fragments: &[PaintFragment]) -> bool {
    let mut depth = 0usize;
    for fragment in fragments {
        match fragment {
            PaintFragment::PushClip { .. } => depth += 1,
            PaintFragment::PopLayer if depth > 0 => depth -= 1,
            PaintFragment::Fill { .. }
            | PaintFragment::GlyphRun(_)
            | PaintFragment::Stroke(_)
            | PaintFragment::Border {
                fallback_for: None, ..
            }
            | PaintFragment::TextDecoration(_) => (),
            _ => return false,
        }
    }
    depth == 0
}

fn plane(
    snapshot: &PaintSnapshot,
    layout: RasterBufferLayout,
    fragments: &[PaintFragment],
    color: PaintColor,
) -> Option<Vec<u8>> {
    let mut resources = RasterPaintResources::new(2 * layout.byte_len);
    let mut bytes = vec![0; layout.byte_len];
    let mut result = Ok(());
    VelloCpuImageRenderer::new(layout.width, layout.height).render(
        |scene| {
            paint_canvas(scene, color, layout.bounds());
            result = paint_fragment_stream(
                scene,
                snapshot,
                fragments,
                f64::from(snapshot.surface.device_scale),
                layout.bounds(),
                &mut resources,
            );
            if result.is_err() {
                scene.reset();
            }
        },
        &mut bytes,
    );
    result.ok()?;
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(bytes)
}

// Source-over is symmetric in the three color channels. Pass both BGRA
// planes in the same order so the resulting buffer is already BGRA.
fn plane_image(bytes: Vec<u8>, width: u32, height: u32) -> ImageBrush {
    ImageBrush {
        image: ImageData {
            data: Blob::new(Arc::new(bytes)),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::AlphaPremultiplied,
            width,
            height,
        },
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: ImageQuality::Low,
            alpha: 1.0,
        },
    }
}

impl ViewportLayer {
    /// Promote only after observing a property change with stable content.
    /// The caller retains its previous successful snapshot throughout this call.
    pub fn capture(
        previous: &PaintSnapshot,
        current: &Arc<PaintSnapshot>,
        layout: RasterBufferLayout,
    ) -> Option<Self> {
        if layout.byte_len > MAX_PLANE_BYTES {
            return None;
        }
        let change = Change::between(previous, current)?;
        let (actual, depth) = validated_snapshot_layout(current).ok()?;
        if layout != actual || depth != 0 {
            return None;
        }
        let (prefix, suffix) = current.fragments.split_at(change.split.index);
        let inside = if change.split.isolated {
            suffix.get(1..suffix.len().checked_sub(1)?)?
        } else {
            suffix
        };
        if inside.is_empty() || !independent(prefix) || !independent(inside) {
            return None;
        }
        let stride = layout.width as usize * 4;
        let mut foreground = plane(current, layout, inside, PaintColor::TRANSPARENT)?;
        let visible = |row: &[u8]| row.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
        let top = foreground.chunks_exact(stride).position(visible)?;
        let end = foreground.chunks_exact(stride).rposition(visible)? + 1;
        let mut columns = layout.width as usize..0;
        for row in foreground.chunks_exact(stride).take(end).skip(top) {
            let pixels = row.as_chunks::<4>().0;
            if let Some(left) = pixels.iter().position(|p| p[3] != 0) {
                let right = pixels.iter().rposition(|p| p[3] != 0)?;
                columns.start = columns.start.min(left);
                columns.end = columns.end.max(right + 1);
            }
        }
        if !change.covers(&columns, &(top..end)) {
            return None;
        }
        // Retain only the visible rectangle. The backdrop is complete so a
        // stale or empty output slot never needs a prior composed frame.
        let span = columns.len() * 4;
        for row in top..end {
            let first = row * stride + columns.start * 4;
            foreground.copy_within(first..first + span, (row - top) * span);
        }
        foreground.truncate((end - top) * span);
        foreground.shrink_to_fit();
        if !change.split.isolated
            && foreground
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] != 0 && p[3] != 255)
        {
            return None;
        }
        let background = plane(current, layout, prefix, current.canvas_color)?;
        if background.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
            return None;
        }
        Some(Self {
            last: Arc::downgrade(current),
            split: change.split,
            foreground: plane_image(foreground, columns.len() as u32, (end - top) as u32),
            clip: change.clip,
            background,
            stride,
            columns,
            rows: top..end,
            opacity: change.opacity,
        })
    }

    /// No scene recording or raster resources are needed on a hit.
    pub fn update(&mut self, next: &Arc<PaintSnapshot>) -> bool {
        let Some(change) = self
            .last
            .upgrade()
            .and_then(|old| Change::between(&old, next))
        else {
            return false;
        };
        if change.split != self.split {
            return false;
        }
        fn shifted(range: &Range<usize>, amount: isize, limit: usize) -> Option<Range<usize>> {
            let end = range.end.checked_add_signed(amount)?;
            (end <= limit).then_some(range.start.checked_add_signed(amount)?..end)
        }
        let Some(columns) = shifted(&self.columns, change.delta[0], self.stride / 4) else {
            return false;
        };
        let Some(rows) = shifted(
            &self.rows,
            change.delta[1],
            self.background.len() / self.stride,
        ) else {
            return false;
        };
        if !change.covers(&columns, &rows) {
            return false;
        }
        self.columns = columns;
        self.rows = rows;
        self.last = Arc::downgrade(next);
        self.opacity = change.opacity;
        self.clip = change.clip;
        true
    }

    /// Full-width rows covering the foreground, in device pixels.
    pub fn rows(&self) -> Range<u32> {
        self.rows.start as u32..self.rows.end as u32
    }

    /// Composite into a complete, opaque viewport. The output can be an old
    /// buffer from any point in the three-slot rotation.
    pub fn compose_bgra(&self, pixels: &mut [u8]) {
        pixels.copy_from_slice(&self.background);
        if !self.split.isolated {
            // The translation proof admits only pixel-aligned opaque fills.
            let dst = &mut pixels[self.rows.start * self.stride..self.rows.end * self.stride];
            let span = self.columns.len() * 4;
            let data = self.foreground.image.data.data();
            for (out, src) in dst
                .chunks_exact_mut(self.stride)
                .zip(data.chunks_exact(span))
            {
                let out = &mut out[self.columns.start * 4..self.columns.end * 4];
                for (out, src) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    if src[3] == 255 {
                        *out = *src;
                    }
                }
            }
            return;
        }
        // Vello uses different fixed-point rounding in fully covered and
        // edge tiles. Preserve the original origin and clip and let the same
        // backend combine the two images. Neither display list is replayed.
        let width = (self.stride / 4) as u32;
        let height = (self.background.len() / self.stride) as u32;
        let rows = self.rows();
        let start = rows.start / TILE_SIZE * TILE_SIZE;
        let end = (rows.end.div_ceil(TILE_SIZE) * TILE_SIZE).min(height);
        let span = start as usize * self.stride..end as usize * self.stride;
        let backdrop = plane_image(self.background[span.clone()].to_vec(), width, end - start);
        let origin = Affine::translate((self.columns.start as f64, self.rows.start as f64));
        VelloCpuImageRenderer::new(width, height).render_rows(
            start..end,
            |scene| {
                scene.draw_image(backdrop.as_ref(), Affine::translate((0., f64::from(start))));
                scene.push_layer(
                    Fill::NonZero,
                    peniko::BlendMode::default(),
                    self.opacity,
                    Affine::IDENTITY,
                    &self.clip,
                    None,
                    None,
                );
                scene.draw_image(self.foreground.as_ref(), origin);
                scene.pop_layer();
            },
            &mut pixels[span],
        );
    }
}

#[cfg(test)]
mod tests;
