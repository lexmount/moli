use anyrender::PaintScene;
use peniko::kurbo::{Affine, Rect};

use super::{
    MaskScratch, RasterPaintResources, ShadowGeometry, paint_mask_image, rasterize_mask_region,
};
use crate::PaintError;

const TILE_EDGE: f64 = 512.0;

/// Cut tiles at integer device pixels, including under rotation. A transformed
/// tile samples beyond its clip, keeping its image edges clear of the seam.
pub(super) fn paint(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    tint: &[[u8; 4]; 256],
    output: Rect,
    resources: &mut RasterPaintResources,
    scratch: &mut MaskScratch,
) -> Result<(), PaintError> {
    let to_device = geometry.to_device;
    let to_samples = to_device.inverse();
    let bounds = to_device
        .transform_rect_bbox(geometry.bounds())
        .intersect(output);
    resources.check_budget(bounds.expand().area() as usize)?;

    let transformed = to_device != Affine::IDENTITY;
    let gutter = if transformed { 1.0 } else { 0.0 };
    let sample_bounds = geometry.bounds().expand().inflate(gutter, gutter);
    let columns = (bounds.x0 / TILE_EDGE).floor() as i64..(bounds.x1 / TILE_EDGE).ceil() as i64;
    let rows = (bounds.y0 / TILE_EDGE).floor() as i64..(bounds.y1 / TILE_EDGE).ceil() as i64;
    for row in rows {
        let y = row as f64 * TILE_EDGE;
        for column in columns.clone() {
            let x = column as f64 * TILE_EDGE;
            let tile = Rect::new(x, y, x + TILE_EDGE, y + TILE_EDGE);
            let region = to_samples
                .transform_rect_bbox(tile)
                .expand()
                .inflate(gutter, gutter)
                .intersect(sample_bounds);
            if region.is_zero_area() {
                continue;
            }
            let work = geometry.mask.raster_bounds(region);
            if work.width().max(work.height()) > f64::from(u16::MAX) {
                return Err(PaintError::BackendDimensionLimit {
                    width: work.width(),
                    height: work.height(),
                    max_dimension: u32::from(u16::MAX),
                });
            }
            // Coverage starts in an RGBA target, then uses A8 scratch for the
            // blur and crop. Charge the retained RGBA tile separately.
            resources.check_budget((work.area() as usize).saturating_mul(7))?;
            let mask = rasterize_mask_region(geometry.mask, region, scratch);
            if mask.pixels.iter().all(|&coverage| coverage == 0) {
                continue;
            }
            resources.reserve(4 * mask.pixels.len())?;
            if transformed {
                scene.push_clip_layer(Affine::IDENTITY, &tile);
            }
            paint_mask_image(
                scene,
                mask,
                to_device * Affine::translate(region.origin().to_vec2()),
                tint,
            );
            if transformed {
                scene.pop_layer();
            }
        }
    }
    Ok(())
}
