use anyrender::{AlphaMask, PaintScene};
use anyrender_vello_cpu::MaskRasterizer;
use peniko::Color;
use peniko::kurbo::{Affine, Rect};

use super::{MaskBlur, RasterPaintResources, ShadowGeometry, rasterize_coverage};
use crate::PaintError;

const TILE_EDGE: f64 = 512.0;

/// Rasterize the caster over the full convolution footprint of `region`,
/// then keep only the requested texels. All bounds are integer pixels in
/// the same sample space, so translating the raster origin preserves phase.
pub(super) fn rasterize_region(
    caster: Rect,
    radii: moli_layout::PaintCornerRadii,
    blurs: (MaskBlur, MaskBlur),
    region: Rect,
    inset: bool,
    rasterizer: &mut MaskRasterizer,
) -> Vec<u8> {
    let (blur_x, blur_y) = blurs;
    let (halo_x, halo_y) = (blur_x.radius(), blur_y.radius());
    let work = region.inflate(halo_x as f64, halo_y as f64);
    let width = work.width() as usize;
    let alpha = rasterize_coverage(caster, radii, blurs, work, rasterizer);

    let (output_width, output_height) = (region.width() as usize, region.height() as usize);
    let mut pixels = Vec::with_capacity(output_width * output_height);
    for row in alpha.chunks_exact(width).skip(halo_y).take(output_height) {
        pixels.extend_from_slice(&row[halo_x..halo_x + output_width]);
    }
    if inset {
        for coverage in &mut pixels {
            *coverage = 255 - *coverage;
        }
    }
    pixels
}

/// Cut tiles at integer *device* pixels, even for rotated shadows. Each
/// tile's image includes its complete source footprint, so its transformed
/// image edges cannot introduce antialiased gaps at the tile boundaries.
pub(super) fn paint(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    color: Color,
    output: Rect,
    resources: &mut RasterPaintResources,
    rasterizer: &mut MaskRasterizer,
) -> Result<(), PaintError> {
    let to_device = geometry.to_device;
    let to_samples = to_device.inverse();
    let bounds = to_device
        .transform_rect_bbox(geometry.bounds())
        .intersect(output);
    // Clip to relevant device pixels before enumerating tiles. The estimate
    // also bounds work when a native filter requests a very large input.
    resources.check_budget(bounds.expand().area() as usize)?;
    let gutter = if to_device == Affine::IDENTITY {
        0.0
    } else {
        1.0
    };
    // At an inset shadow's border the mask can still be fully opaque. Let
    // the rounded border clip supply the coverage for that edge once.
    let sample_bounds = geometry.bounds().expand().inflate(gutter, gutter);
    let columns = (bounds.x0 / TILE_EDGE).floor() as i64..(bounds.x1 / TILE_EDGE).ceil() as i64;
    let rows = (bounds.y0 / TILE_EDGE).floor() as i64..(bounds.y1 / TILE_EDGE).ceil() as i64;
    for row in rows {
        let y = row as f64 * TILE_EDGE;
        for column in columns.clone() {
            let x = column as f64 * TILE_EDGE;
            let tile = Rect::new(x, y, x + TILE_EDGE, y + TILE_EDGE);
            let samples = to_samples
                .transform_rect_bbox(tile)
                .expand()
                .inflate(gutter, gutter)
                .intersect(sample_bounds);
            if !samples.is_zero_area() {
                paint_tile(scene, geometry, color, tile, samples, resources, rasterizer)?;
            }
        }
    }
    Ok(())
}

fn paint_tile(
    scene: &mut impl PaintScene,
    geometry: &ShadowGeometry,
    color: Color,
    tile: Rect,
    samples: Rect,
    resources: &mut RasterPaintResources,
    rasterizer: &mut MaskRasterizer,
) -> Result<(), PaintError> {
    let (blur_x, blur_y) = geometry.blurs;
    let work = samples.inflate(blur_x.radius() as f64, blur_y.radius() as f64);
    if work.width().max(work.height()) > f64::from(u16::MAX) {
        return Err(PaintError::BackendDimensionLimit {
            width: work.width(),
            height: work.height(),
            max_dimension: u32::from(u16::MAX),
        });
    }
    // Account for coverage, the transposed blur buffer and rasterizer scratch
    // before growing them. Retained tiles are charged separately when drawn.
    resources.check_budget((work.area() as usize).saturating_mul(4))?;
    let pixels = rasterize_region(
        geometry.caster,
        geometry.radii,
        geometry.blurs,
        samples,
        geometry.inset,
        rasterizer,
    );
    if pixels.iter().all(|&coverage| coverage == 0) {
        return Ok(());
    }
    let mask = AlphaMask::new(
        samples.width() as u16,
        samples.height() as u16,
        pixels.into(),
    )
    .expect("tile dimensions match its A8 coverage");
    resources.reserve_shadow_mask(&mask)?;
    let transformed = geometry.to_device != Affine::IDENTITY;
    if transformed {
        scene.push_clip_layer(Affine::IDENTITY, &tile);
    }
    scene.draw_alpha_mask(
        &mask,
        color,
        geometry.to_device * Affine::translate(samples.origin().to_vec2()),
    );
    if transformed {
        scene.pop_layer();
    }
    Ok(())
}
