use anyrender::PaintScene;
use peniko::kurbo::{Affine, Rect};

use super::{
    MaskBlur, MaskGeometry, MaskScratch, RasterPaintResources, ShadowGeometry, paint_mask_image,
    rasterize_mask_region,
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

    let region = Region::new(geometry, bounds);
    let work = region.mask.raster_bounds(region.sample);
    if work.width().max(work.height()) <= f64::from(u16::MAX)
        && MaskScratch::required_bytes(work.area() as usize) <= MAX_MASK_SCRATCH_BYTES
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
    // Filter input can extend beyond the validated output layout. Bound the
    // area traversed when it takes multiple tiles to sample.
    resources.check_budget(bounds.area() as usize)?;
    let columns = (bounds.x0 / TILE_EDGE).floor() as i64..(bounds.x1 / TILE_EDGE).ceil() as i64;
    let rows = (bounds.y0 / TILE_EDGE).floor() as i64..(bounds.y1 / TILE_EDGE).ceil() as i64;
    for row in rows {
        let y = row as f64 * TILE_EDGE;
        for column in columns.clone() {
            let x = column as f64 * TILE_EDGE;
            let tile = Rect::new(x, y, x + TILE_EDGE, y + TILE_EDGE).intersect(bounds);
            let region = Region::new(geometry, tile);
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

struct Region {
    mask: MaskGeometry,
    destination: Rect,
    sample: Rect,
}

impl Region {
    fn new(geometry: &ShadowGeometry, output: Rect) -> Self {
        let destination = required_region(geometry, output);
        let mut sample = destination;
        let mut mask = geometry.mask;
        let [[left, right], [top, bottom]] = mask.axis_radii();
        let (x, y) = (mask.blurs.0.radius() as f64, mask.blurs.1.radius() as f64);
        let caster = mask.caster;
        // A strip whose convolution stays between the corners has the same
        // coverage in every column or row of the sample plane.
        if sample.x0 >= (caster.x0 + f64::from(left)).ceil() + x
            && sample.x1 <= (caster.x1 - f64::from(right)).floor() - x
            && sample.width() > 1.0
        {
            sample.x1 = sample.x0 + 1.0;
            mask.blurs.0 = MaskBlur::Small(0.0);
        }
        if sample.y0 >= (caster.y0 + f64::from(top)).ceil() + y
            && sample.y1 <= (caster.y1 - f64::from(bottom)).floor() - y
            && sample.height() > 1.0
        {
            sample.y1 = sample.y0 + 1.0;
            mask.blurs.1 = MaskBlur::Small(0.0);
        }
        Self {
            mask,
            destination,
            sample,
        }
    }
}

fn paint_region(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    tint: &[[u8; 4]; 256],
    output: Rect,
    region: Region,
    resources: &mut RasterPaintResources,
    scratch: &mut MaskScratch,
) -> Result<(), PaintError> {
    if region.sample.is_zero_area() {
        return Ok(());
    }
    let work = region.mask.raster_bounds(region.sample);
    if work.width().max(work.height()) > f64::from(u16::MAX) {
        return Err(PaintError::BackendDimensionLimit {
            width: work.width(),
            height: work.height(),
            max_dimension: u32::from(u16::MAX),
        });
    }
    let image_bytes = (region.sample.area() as usize).saturating_mul(4);
    resources.check_budget(
        MaskScratch::required_bytes(work.area() as usize).saturating_add(image_bytes),
    )?;
    let mask = rasterize_mask_region(region.mask, region.sample, scratch);
    if mask.pixels.iter().all(|&coverage| coverage == 0) {
        return Ok(());
    }
    resources.reserve(image_bytes)?;
    let transformed = geometry.to_device != Affine::IDENTITY;
    if transformed {
        scene.push_clip_layer(peniko::Fill::NonZero, Affine::IDENTITY, &output);
    }
    let destination = region.destination;
    let transform = geometry.to_device
        * Affine::translate(destination.origin().to_vec2())
        * Affine::scale_non_uniform(
            destination.width() / region.sample.width(),
            destination.height() / region.sample.height(),
        );
    paint_mask_image(scene, mask, transform, tint);
    if transformed {
        scene.pop_layer();
    }
    Ok(())
}
