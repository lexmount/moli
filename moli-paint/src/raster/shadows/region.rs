use anyrender::PaintScene;
use peniko::kurbo::{Affine, Rect};

use super::{
    MaskScratch, RasterPaintResources, ShadowGeometry, paint_mask_image, rasterize_mask_region,
};
use crate::PaintError;

const TILE_EDGE: f64 = 512.0;
// Bound a single mask's scratch independently of the raster's available budget.
// A projected 512-pixel tile with the maximum blur halo fits this bound.
const MAX_MASK_SCRATCH_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn paint(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    tint: &[[u8; 4]; 256],
    output: Rect,
    resources: &mut RasterPaintResources,
    scratch: &mut MaskScratch,
) -> Result<(), PaintError> {
    let bounds = geometry
        .to_device
        .transform_rect_bbox(geometry.bounds())
        .intersect(output)
        .expand();
    resources.check_budget(bounds.area() as usize)?;

    let region = required_region(geometry, bounds);
    let work = geometry.mask.raster_bounds(region);
    if work.width().max(work.height()) <= f64::from(u16::MAX)
        && scratch_bytes(work) <= MAX_MASK_SCRATCH_BYTES
    {
        paint_region(scene, geometry, tint, bounds, region, resources, scratch)
    } else {
        paint_tiles(scene, geometry, tint, bounds, resources, scratch)
    }
}

/// Cut oversized regions at integer device pixels, including under rotation.
pub(super) fn paint_tiles(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    tint: &[[u8; 4]; 256],
    bounds: Rect,
    resources: &mut RasterPaintResources,
    scratch: &mut MaskScratch,
) -> Result<(), PaintError> {
    let columns = (bounds.x0 / TILE_EDGE).floor() as i64..(bounds.x1 / TILE_EDGE).ceil() as i64;
    let rows = (bounds.y0 / TILE_EDGE).floor() as i64..(bounds.y1 / TILE_EDGE).ceil() as i64;
    for row in rows {
        let y = row as f64 * TILE_EDGE;
        for column in columns.clone() {
            let x = column as f64 * TILE_EDGE;
            let tile = Rect::new(x, y, x + TILE_EDGE, y + TILE_EDGE).intersect(bounds);
            let region = required_region(geometry, tile);
            paint_region(scene, geometry, tint, tile, region, resources, scratch)?;
        }
    }
    Ok(())
}

fn required_region(geometry: &ShadowGeometry, output: Rect) -> Rect {
    let gutter = if geometry.to_device == Affine::IDENTITY {
        0.0
    } else {
        1.0
    };
    // Sample past a transformed clip edge so the image quad cannot antialias
    // the same edge a second time.
    geometry
        .to_device
        .inverse()
        .transform_rect_bbox(output)
        .expand()
        .inflate(gutter, gutter)
        .intersect(geometry.bounds().expand().inflate(gutter, gutter))
}

fn scratch_bytes(work: Rect) -> usize {
    // RGBA coverage, alpha, blur intermediate, and cropped coverage.
    (work.area() as usize).saturating_mul(7)
}

fn paint_region(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    tint: &[[u8; 4]; 256],
    output: Rect,
    region: Rect,
    resources: &mut RasterPaintResources,
    scratch: &mut MaskScratch,
) -> Result<(), PaintError> {
    if region.is_zero_area() {
        return Ok(());
    }
    let work = geometry.mask.raster_bounds(region);
    if work.width().max(work.height()) > f64::from(u16::MAX) {
        return Err(PaintError::BackendDimensionLimit {
            width: work.width(),
            height: work.height(),
            max_dimension: u32::from(u16::MAX),
        });
    }
    let image_bytes = (region.area() as usize).saturating_mul(4);
    resources.check_budget(scratch_bytes(work).saturating_add(image_bytes))?;
    let mask = rasterize_mask_region(geometry.mask, region, scratch);
    if mask.pixels.iter().all(|&coverage| coverage == 0) {
        return Ok(());
    }
    resources.reserve(image_bytes)?;
    let transformed = geometry.to_device != Affine::IDENTITY;
    if transformed {
        scene.push_clip_layer(Affine::IDENTITY, &output);
    }
    paint_mask_image(
        scene,
        mask,
        geometry.to_device * Affine::translate(region.origin().to_vec2()),
        tint,
    );
    if transformed {
        scene.pop_layer();
    }
    Ok(())
}
