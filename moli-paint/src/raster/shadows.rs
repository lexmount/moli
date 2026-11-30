//! Reuse device-pixel box shadows as their owning boxes move.

use std::{cell::RefCell, collections::VecDeque, sync::Arc};

use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::{PaintBoxShadow, PaintTransform2D};
use peniko::kurbo::{Affine, Point, Rect, Vec2};
use peniko::{
    Blob, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality, ImageSampler,
};

use crate::geometry::device_transform;
use crate::scene::paint_box_shadow;

const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_RASTER_SHADOW_IMAGE_BYTES: usize = 2 * MAX_CACHE_BYTES;
const MAX_ENTRIES: usize = 16;
const TILE_SIDE: usize = 256;

thread_local! {
    static SHADOWS: RefCell<ShadowCache> = const { RefCell::new(ShadowCache {
        entries: VecDeque::new(),
        bytes: 0,
    }) };
}

#[derive(PartialEq)]
struct ShadowKey {
    shadow: PaintBoxShadow,
    transform: Affine,
}

impl ShadowKey {
    fn new(shadow: &PaintBoxShadow, scale: f64) -> Option<(Self, Vec2)> {
        if !shadow.blur_radius.is_finite()
            || shadow.blur_radius <= 0.0
            || shadow.color.alpha <= 0.0
            || !shadow.spread_radius.is_finite()
            || !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
            || !shadow.rect.width.is_finite()
            || !shadow.rect.height.is_finite()
            || shadow.rect.width <= 0.0
            || shadow.rect.height <= 0.0
        {
            return None;
        }

        let device = device_transform(shadow.transform, scale);
        let [sx, yx, xy, sy, _, _] = device.as_coeffs();
        if yx != 0.0 || xy != 0.0 || sx <= 0.0 || sy <= 0.0 {
            return None;
        }
        let origin = device * Point::new(f64::from(shadow.rect.x), f64::from(shadow.rect.y));
        if !origin.is_finite() {
            return None;
        }
        let position = Vec2::new(origin.x.floor(), origin.y.floor());
        // A whole device-pixel translation preserves antialiasing. Keep the
        // fractional part of the origin and the scale in the key.
        let transform =
            Affine::translate(origin.to_vec2() - position) * Affine::scale_non_uniform(sx, sy);
        let mut shadow = shadow.clone();
        shadow.rect.x = 0.0;
        shadow.rect.y = 0.0;
        shadow.transform = PaintTransform2D::IDENTITY;
        Some((Self { shadow, transform }, position))
    }

    fn bounds(&self) -> Option<Rect> {
        let shadow = &self.shadow;
        let mut rect = Rect::new(
            0.0,
            0.0,
            f64::from(shadow.rect.width),
            f64::from(shadow.rect.height),
        );
        if !shadow.inset {
            // Four Gaussian standard deviations cover Vello's analytic blur
            // support. Clip the source bitmap to this ink rather than the page.
            let outset =
                f64::from(shadow.spread_radius.max(0.0)) + 2.0 * f64::from(shadow.blur_radius);
            rect = rect.inflate(outset, outset)
                + Vec2::new(f64::from(shadow.offset.x), f64::from(shadow.offset.y));
        }
        let bounds = self
            .transform
            .transform_rect_bbox(rect)
            .inflate(1.0, 1.0)
            .expand();
        let (width, height) = (bounds.width(), bounds.height());
        (bounds.is_finite()
            && width > 0.0
            && height > 0.0
            && width <= f64::from(u16::MAX)
            && height <= f64::from(u16::MAX)
            && width * height * 4.0 <= MAX_CACHE_BYTES as f64)
            .then_some(bounds)
    }
}

struct ShadowTile {
    offset: Vec2,
    brush: ImageBrush,
}

struct ShadowMask {
    tiles: Vec<ShadowTile>,
    bytes: usize,
}

impl ShadowMask {
    fn render(key: &ShadowKey, bounds: Rect) -> Self {
        let origin = bounds.origin().to_vec2();
        let (width, height) = (bounds.width() as usize, bounds.height() as usize);
        let mut buffer = Vec::new();
        let mut renderer = VelloCpuImageRenderer::new(width as u32, height as u32);
        renderer.render_to_vec(
            |scene| {
                paint_box_shadow(
                    scene,
                    &key.shadow,
                    Affine::translate(-origin) * key.transform,
                );
            },
            &mut buffer,
        );

        let mut tiles = Vec::new();
        let mut bytes = 0;
        for y in (0..height).step_by(TILE_SIDE) {
            let tile_height = (height - y).min(TILE_SIDE);
            let rows = buffer.chunks_exact(width * 4).skip(y).take(tile_height);
            for x in (0..width).step_by(TILE_SIDE) {
                let tile_width = (width - x).min(TILE_SIDE);
                let parts = rows.clone().map(|row| &row[x * 4..(x + tile_width) * 4]);
                // In particular, the clipped-out interior of an outset shadow
                // occupies no storage and does not need to be drawn.
                if !parts
                    .clone()
                    .any(|row| row.iter().skip(3).step_by(4).any(|alpha| *alpha != 0))
                {
                    continue;
                }
                let mut pixels = Vec::with_capacity(tile_width * tile_height * 4);
                for row in parts {
                    pixels.extend_from_slice(row);
                }
                bytes += pixels.len();
                tiles.push(ShadowTile {
                    offset: origin + Vec2::new(x as f64, y as f64),
                    brush: ImageBrush {
                        image: ImageData {
                            data: Blob::new(Arc::new(pixels)),
                            format: ImageFormat::Rgba8,
                            alpha_type: ImageAlphaType::AlphaPremultiplied,
                            width: tile_width as u32,
                            height: tile_height as u32,
                        },
                        sampler: ImageSampler {
                            quality: ImageQuality::Low,
                            ..ImageSampler::default()
                        },
                    },
                });
            }
        }
        Self { tiles, bytes }
    }

    fn paint(&self, scene: &mut impl PaintScene, position: Vec2) {
        for tile in &self.tiles {
            scene.draw_image(
                tile.brush.as_ref(),
                Affine::translate(position + tile.offset),
            );
        }
    }
}

struct ShadowEntry {
    key: ShadowKey,
    mask: Option<ShadowMask>,
}

impl ShadowEntry {
    fn bytes(&self) -> usize {
        self.mask.as_ref().map_or(0, |mask| mask.bytes)
    }
}

struct ShadowCache {
    entries: VecDeque<ShadowEntry>,
    bytes: usize,
}

impl ShadowCache {
    fn insert(&mut self, entry: ShadowEntry) {
        let bytes = entry.bytes();
        while self.entries.len() >= MAX_ENTRIES || self.bytes + bytes > MAX_CACHE_BYTES {
            self.bytes -= self
                .entries
                .pop_front()
                .expect("bounded shadow entry")
                .bytes();
        }
        self.bytes += bytes;
        self.entries.push_back(entry);
    }

    fn paint(
        &mut self,
        scene: &mut impl PaintScene,
        key: ShadowKey,
        bounds: Rect,
        position: Vec2,
        image_bytes: &mut usize,
    ) -> bool {
        let Some(index) = self.entries.iter().position(|entry| entry.key == key) else {
            // Draw the first occurrence directly. A one-off shadow or an
            // animation of its shape should not allocate a retained bitmap.
            self.insert(ShadowEntry { key, mask: None });
            return false;
        };
        let mut entry = self.entries.remove(index).expect("known shadow index");
        self.bytes -= entry.bytes();
        if entry.mask.is_none() && bounds.area() * 4.0 <= *image_bytes as f64 {
            entry.mask = Some(ShadowMask::render(&entry.key, bounds));
        }
        let mut painted = false;
        if let Some(mask) = &entry.mask
            && mask.bytes <= *image_bytes
        {
            // Recorded draw commands can outlive eviction, and Vello encodes
            // image bytes into the scene. Bound this work per raster call too.
            *image_bytes -= mask.bytes;
            mask.paint(scene, position);
            painted = true;
        }
        self.insert(entry);
        painted
    }
}

pub(super) fn paint_cached_shadow(
    scene: &mut impl PaintScene,
    shadow: &PaintBoxShadow,
    scale: f64,
    image_bytes: &mut usize,
) -> bool {
    if *image_bytes == 0 {
        return false;
    }
    let Some((key, position)) = ShadowKey::new(shadow, scale) else {
        return false;
    };
    let Some(bounds) = key.bounds() else {
        return false;
    };
    SHADOWS.with_borrow_mut(|cache| cache.paint(scene, key, bounds, position, image_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_layout::{
        PaintColor, PaintCornerRadii, PaintCornerRadius, PaintFragment, PaintPoint, PaintRect,
        PaintSnapshot, PaintViewport,
    };

    #[test]
    fn translated_box_shadow_reuses_pixels_at_the_same_device_phase() {
        for inset in [false, true] {
            SHADOWS.with_borrow_mut(|cache| {
                cache.entries.clear();
                cache.bytes = 0;
            });
            let shadow = PaintBoxShadow {
                rect: PaintRect::new(23.25, 20.5, 270.0, 174.5),
                radii: PaintCornerRadii::all(PaintCornerRadius::new(13.0, 9.0)),
                color: PaintColor::new(0.17, 0.38, 0.63, 0.6),
                offset: PaintPoint::new(3.75, -2.25),
                blur_radius: 12.0,
                spread_radius: 2.0,
                inset,
                transform: PaintTransform2D::IDENTITY,
            };
            let snapshot = |x, y| {
                let mut snapshot =
                    PaintSnapshot::new(PaintViewport::new(340, 232, 2.0), PaintColor::WHITE);
                let mut shadow = shadow.clone();
                shadow.transform.coefficients[4] = x;
                shadow.transform.coefficients[5] = y;
                snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
                snapshot
            };
            let translated = snapshot(-27.0, 19.0);
            // The first draw is the direct analytic path. The second draw at
            // a different offset fills the mask, which the third reuses.
            let direct = crate::raster_snapshot(&translated).unwrap();
            SHADOWS.with_borrow(|cache| assert_eq!(cache.bytes, 0));
            crate::raster_snapshot(&snapshot(0.0, 0.0)).unwrap();
            let reused = crate::raster_snapshot(&translated).unwrap();
            SHADOWS.with_borrow(|cache| {
                assert_eq!(cache.entries.len(), 1);
                assert!(cache.bytes > 0);
            });
            let max_difference = direct
                .rgba
                .iter()
                .zip(&reused.rgba)
                .map(|(before, after)| before.abs_diff(*after))
                .max()
                .unwrap();
            assert!(
                max_difference <= 2,
                "inset={inset}, max difference={max_difference}"
            );

            let new_phase = snapshot(-26.75, 19.0);
            crate::raster_snapshot(&new_phase).unwrap();
            SHADOWS.with_borrow(|cache| {
                assert_eq!(cache.entries.len(), 2);
                assert!(cache.entries.back().unwrap().mask.is_none());
            });
        }
    }
}
