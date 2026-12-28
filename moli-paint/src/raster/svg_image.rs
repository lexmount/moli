//! Rasterize SVG images and repeating patterns at their device-pixel size.

use std::sync::{Arc, Weak};

use anyrender::PaintScene;
use hashlink::LinkedHashMap;
use moli_image::RgbaImage;
use moli_layout::{
    LayoutTransform2D, PaintColor, PaintFragment, PaintImageSampling, PaintRect, PaintSnapshot,
    PaintSvgImage, PaintViewport, svg::SvgPaintScene,
};
use peniko::{
    Extend,
    kurbo::{Affine, Rect},
};

use super::{RasterPaintResources, remaining_raster_bytes};
use crate::{
    PaintError,
    geometry::device_transform,
    scene::{positioned_svg_image, raster_brush},
};

// One retention budget across raster workers. Bound the number of
// entries too, since an image can be as small as a single pixel.
const MAX_BYTES: usize = crate::MAX_TRANSIENT_RASTER_BYTES / 16;
pub(super) const MAX_ENTRIES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SvgRasterKey {
    scene: usize,
    size: [u32; 2],
    content: [u32; 2],
    // Only the mapping into the tile belongs here. The destination and
    // scroll phase are applied by the brush when the image is consumed.
    placement: [u64; 6],
}

struct RasterizedSvg {
    // Prevent address reuse without keeping the layout or its geometry alive.
    scene: Weak<SvgPaintScene>,
    pixels: Option<Arc<RgbaImage>>,
    paint: u64,
}

impl RasterizedSvg {
    fn bytes(&self) -> usize {
        self.pixels.as_ref().map_or(0, |image| image.rgba.len())
    }
}

/// Reusable resources for a sequence of raster jobs.
#[derive(Default)]
pub struct RasterCache {
    #[cfg(feature = "molio")]
    pub(super) viewport: Option<super::ViewportRenderer>,
    #[cfg(feature = "molio")]
    pub(super) text_shadows: super::text_shadow::ShadowCache,
    images: LinkedHashMap<SvgRasterKey, RasterizedSvg>,
    retained_limit: Option<usize>,
    bytes: usize,
    paint: u64,
}

impl RasterPaintResources<'_> {
    pub(crate) fn svg_pattern(
        &mut self,
        svg: &Arc<SvgPaintScene>,
        size: [u32; 2],
        content: [u32; 2],
        placement: LayoutTransform2D,
    ) -> Result<Option<Arc<RgbaImage>>, PaintError> {
        let Some(cache) = self.cache.as_deref_mut() else {
            return Ok(None);
        };
        cache.rasterize(
            svg,
            size,
            content,
            placement,
            Some(&mut self.remaining_bytes),
        )
    }
}

impl RasterCache {
    /// Each serial worker owns its own cache. Share the retained byte ceiling
    /// without locking on the hot path or sharing a renderer between threads.
    pub fn for_workers(count: usize) -> Self {
        Self {
            retained_limit: Some(MAX_BYTES / count.max(1)),
            ..Self::default()
        }
    }

    pub(super) fn resources(&mut self, surface_bytes: usize) -> RasterPaintResources<'_> {
        self.paint = self.paint.wrapping_add(1);
        self.images.retain(|_, entry| {
            let alive = entry.scene.strong_count() != 0 && entry.pixels.is_some();
            if !alive {
                self.bytes -= entry.bytes();
            }
            alive
        });
        RasterPaintResources {
            cache: Some(self),
            fill_rounded_borders: true,
            ..RasterPaintResources::new(surface_bytes)
        }
    }

    pub(super) fn paint(
        &mut self,
        scene: &mut impl PaintScene,
        snapshot: &PaintSnapshot,
        fragment: &PaintSvgImage,
        scale: f64,
        input: Rect,
    ) -> bool {
        let Some((svg, placement)) = positioned_svg_image(snapshot, fragment) else {
            return true;
        };
        if !svg.clips_viewport() {
            return false;
        }
        let size = svg.size();
        let viewport = Rect::new(0.0, 0.0, size.width.into(), size.height.into());
        let transform = device_transform(placement, scale);
        let region = transform.transform_rect_bbox(viewport);
        if region.inflate(1.0, 1.0).intersect(input).is_zero_area() {
            return true;
        }
        let [a, b, c, d, _, _] = transform.as_coeffs();
        if b != 0.0 || c != 0.0 || a <= 0.0 || d <= 0.0 {
            return false;
        }
        let edges = [region.x0, region.y0, region.x1, region.y1];
        let snapped = edges.map(f64::round);
        if edges.iter().zip(snapped).any(|(&edge, snapped)| {
            !edge.is_finite() || (edge - snapped).abs() > 8.0 * f64::EPSILON * edge.abs().max(1.0)
        }) {
            return false;
        }
        let [x, y, right, bottom] = snapped;
        let (width, height) = ((right - x) as u32, (bottom - y) as u32);
        let dimensions = [width, height];
        let placement = LayoutTransform2D::scale(
            f64::from(width) / viewport.width(),
            f64::from(height) / viewport.height(),
        );
        let Ok(Some(raster)) = self.rasterize(svg, dimensions, dimensions, placement, None) else {
            return false;
        };
        let brush = raster_brush(
            raster,
            PaintImageSampling::Nearest,
            Extend::Pad,
            Extend::Pad,
        );
        scene.draw_image(brush.as_ref(), Affine::translate((x, y)));
        true
    }

    fn rasterize(
        &mut self,
        svg: &Arc<SvgPaintScene>,
        size: [u32; 2],
        content: [u32; 2],
        placement: LayoutTransform2D,
        transient_bytes: Option<&mut usize>,
    ) -> Result<Option<Arc<RgbaImage>>, PaintError> {
        let key = SvgRasterKey {
            scene: Arc::as_ptr(svg).addr(),
            size,
            content,
            placement: placement.coefficients.map(f64::to_bits),
        };
        if let Some(hit) = self.images.to_back(&key) {
            hit.paint = self.paint;
            return Ok(hit.pixels.clone());
        }
        let Some(bytes) = (size[0] as usize)
            .checked_mul(size[1] as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .filter(|bytes| (1..=MAX_BYTES).contains(bytes))
        else {
            return Ok(None);
        };
        let retain = self.make_room(bytes);
        if !retain {
            // A band can skip earlier images that filled the cache on a full
            // paint. Render the same period against the transient budget.
            let Some(remaining) = transient_bytes else {
                return Ok(None);
            };
            *remaining = remaining_raster_bytes(*remaining, bytes)?;
        }
        let mut tile = PaintSnapshot::new(
            PaintViewport::new(size[0], size[1], 1.0),
            PaintColor::TRANSPARENT,
        );
        if content != size {
            tile.push_fragment(PaintFragment::push_clip(PaintRect::new(
                0.0,
                0.0,
                content[0] as f32,
                content[1] as f32,
            )));
        }
        svg.paint_image(&mut tile, placement);
        if content != size {
            tile.push_fragment(PaintFragment::PopLayer);
        }
        let pixels = match super::raster_snapshot(&tile) {
            Ok(image) => Some(Arc::new(image)),
            Err(error @ PaintError::TransientRasterBudgetExceeded { .. }) => return Err(error),
            Err(_) => None,
        };
        if !retain {
            return Ok(pixels);
        }
        let entry = RasterizedSvg {
            scene: Arc::downgrade(svg),
            pixels: pixels.clone(),
            paint: self.paint,
        };
        self.bytes += entry.bytes();
        self.images.insert(key, entry);
        Ok(pixels)
    }

    fn make_room(&mut self, bytes: usize) -> bool {
        while self.bytes + bytes > self.retained_limit.unwrap_or(MAX_BYTES)
            || self.images.len() >= MAX_ENTRIES
        {
            // The current scene may still hold the pixels of any image it
            // used. Evicting those entries would not reclaim their memory.
            let Some(oldest) = self.images.front_entry() else {
                return false;
            };
            if oldest.get().paint == self.paint {
                return false;
            }
            self.bytes -= oldest.remove().bytes();
        }
        true
    }

    #[cfg(all(test, feature = "molio"))]
    pub(super) fn last_image(&self) -> Weak<RgbaImage> {
        Arc::downgrade(self.images.back().unwrap().1.pixels.as_ref().unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::native_svg_scene;
    use super::*;

    #[test]
    fn concurrent_workers_share_the_retained_image_budget() {
        let mut cache = RasterCache::for_workers(2);
        assert!(cache.make_room(MAX_BYTES / 2));
        assert!(!cache.make_room(MAX_BYTES / 2 + 1));
        assert!(RasterCache::default().make_room(MAX_BYTES));
    }

    #[test]
    fn raster_budget_evicts_oldest_unused_pixels_and_protects_the_current_paint() {
        let svg = native_svg_scene(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2"/></svg>"#,
            2.0, 2.0,
        );
        let mut cache = RasterCache::default();
        let tile = |cache: &mut RasterCache, size: u32| {
            let placement = LayoutTransform2D::scale(f64::from(size) / 2.0, 1.0);
            let image = cache
                .rasterize(&svg, [size, 2], [size, 2], placement, None)
                .unwrap()
                .unwrap();
            Arc::downgrade(&image)
        };
        let first = tile(&mut cache, 2);
        let second = tile(&mut cache, 3);
        assert_eq!(cache.bytes, 40);
        assert!(!cache.make_room(MAX_BYTES));
        cache.resources(0);
        assert!(first.ptr_eq(&tile(&mut cache, 2)));
        assert!(cache.make_room(MAX_BYTES - 16));
        assert!(second.upgrade().is_none());
        assert_eq!(cache.bytes, 16);
        assert!(!cache.make_room(MAX_BYTES + 1));
        assert!(first.upgrade().is_some());
        drop(svg);
        cache.resources(0);
        assert_eq!(cache.bytes, 0);
        assert!(first.upgrade().is_none());
    }
}
