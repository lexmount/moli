//! Reuse device-aligned SVG pixels during paint and across viewport frames.

use std::{collections::HashMap, sync::Arc};

use anyrender::PaintScene;
use moli_image::RgbaImage;
use moli_layout::{PaintImageSampling, PaintSnapshot, PaintSvgImage, svg::SvgPaintScene};
use peniko::{
    Extend,
    kurbo::{Affine, Rect},
};

use crate::{
    geometry::device_transform,
    scene::{positioned_svg_image, raster_brush},
};

type SvgRasterKey = (*const SvgPaintScene, u32, u32);

struct RasterizedSvg {
    // Keep the address used in the map key owned until this paint ends.
    _scene: Arc<SvgPaintScene>,
    pixels: Option<Arc<RgbaImage>>,
}

/// One repeated tile from the previous viewport paint. The weak reference
/// identifies the immutable scene without keeping its geometry alive.
#[derive(Default)]
pub struct ViewportRasterCache {
    pub(super) tile: Option<(std::sync::Weak<SvgPaintScene>, Arc<RgbaImage>)>,
}

impl ViewportRasterCache {
    fn take_matching(
        &mut self,
        scene: &Arc<SvgPaintScene>,
        width: u32,
        height: u32,
    ) -> Option<Arc<RgbaImage>> {
        self.tile
            .take_if(|(previous, image)| {
                previous.as_ptr() == Arc::as_ptr(scene)
                    && image.width == width
                    && image.height == height
            })
            .map(|(_, image)| image)
    }
}

pub(super) struct SvgImageRasterCache {
    pixels: HashMap<SvgRasterKey, RasterizedSvg>,
    remaining: usize,
    pub(super) previous: ViewportRasterCache,
}

impl Default for SvgImageRasterCache {
    fn default() -> Self {
        Self {
            pixels: HashMap::new(),
            remaining: crate::MAX_TRANSIENT_RASTER_BYTES / 16,
            previous: ViewportRasterCache::default(),
        }
    }
}

impl SvgImageRasterCache {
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
        let Some(raster) = self.rasterize(svg, width, height) else {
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
        width: u32,
        height: u32,
    ) -> Option<&Arc<RgbaImage>> {
        if width == 0 || height == 0 {
            return None;
        }
        let bytes = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        let key = Arc::as_ptr(svg);
        let raster = match self.pixels.entry((key, width, height)) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                if bytes > self.remaining {
                    return None;
                }
                let raster = self.previous.take_matching(svg, width, height).or_else(|| {
                    let raster = super::raster_svg_scene(svg, width, height).ok()?;
                    RgbaImage::try_new(width, height, raster.rgba)
                        .ok()
                        .map(Arc::new)
                });
                if raster.is_some() {
                    self.remaining -= bytes;
                }
                entry.insert(RasterizedSvg {
                    _scene: svg.clone(),
                    pixels: raster,
                })
            }
        };
        raster.pixels.as_ref()
    }
}

impl super::RasterPaintResources {
    pub(crate) fn svg_tile(
        &mut self,
        svg: &Arc<SvgPaintScene>,
        width: u32,
        height: u32,
    ) -> Option<&Arc<RgbaImage>> {
        let image = self.svg_images.as_mut()?.rasterize(svg, width, height)?;
        #[cfg(feature = "molio")]
        if let Some(cache) = &mut self.viewport {
            cache.tile = Some((Arc::downgrade(svg), image.clone()));
        }
        Some(image)
    }
}
