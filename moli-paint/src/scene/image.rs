// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Raster images and native SVG scenes with shared destination geometry.

use crate::geometry::device_transform;
use anyrender::PaintScene;
use moli_layout::{
    LayoutTransform2D, PaintColor, PaintImage, PaintImageSampling, PaintSnapshot, PaintSvgImage,
    svg::SvgPaintScene,
};
use peniko::kurbo::Affine;
use peniko::{
    Blob, Extend, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality, ImageSampler,
};

/// Largest singular value of the source-to-device linear map. Cropping a
/// photo to a sliver changes visibility but never the scale of that sliver.
pub(super) fn raster_scale(
    transform: Affine,
    source: (u32, u32),
    destination: (f64, f64),
    sampling: PaintImageSampling,
) -> f64 {
    if matches!(sampling, PaintImageSampling::Nearest) || source.0 == 0 || source.1 == 0 {
        return 1.;
    }
    let [a, b, c, d, _, _] = (transform
        * Affine::scale_non_uniform(
            destination.0 / f64::from(source.0),
            destination.1 / f64::from(source.1),
        ))
    .as_coeffs();
    if b == 0. && c == 0. {
        return a.abs().max(d.abs());
    }
    ((a + d).hypot(b - c) + (a - d).hypot(b + c)) * 0.5
}

/// Restrict windows to levels with exact, integral device placement.
/// Include a texel on either side for linear sampling.
fn visible_region(
    to_device: Affine,
    (width, height): (u32, u32),
    sampling: PaintImageSampling,
    input: peniko::kurbo::Rect,
) -> Option<moli_image::RasterRegion> {
    let [a, 0., 0., d, x, y] = to_device.as_coeffs() else {
        return None;
    };
    let divisor = a.recip() as u32;
    if a != d
        || a != 1. / f64::from(divisor)
        || (divisor > 1 && matches!(sampling, PaintImageSampling::Nearest))
        || x.fract() != 0.
        || y.fract() != 0.
        || !input.is_finite()
    {
        return None;
    }
    let (width, height) = moli_image::RasterRegion::level_size((width, height), divisor)?;
    let left = ((input.x0 - x).floor() - 1.) as u32;
    let top = ((input.y0 - y).floor() - 1.) as u32;
    let right = (((input.x1 - x).ceil() + 1.) as u32).min(width);
    let bottom = (((input.y1 - y).ceil() + 1.) as u32).min(height);
    let w = right.checked_sub(left)?;
    let h = bottom.checked_sub(top)?;
    let area = u64::from(w) * u64::from(h);
    (area > 0 && area <= u64::from(width) * u64::from(height) / 4).then_some(
        moli_image::RasterRegion {
            divisor,
            x: left,
            y: top,
            width: w,
            height: h,
        },
    )
}

// Vello converts the entire brush to premultiplied pixels at each draw.
// Keep this optional copy local to paint and within the scene's scratch budget.
fn window_pixels(
    pixels: moli_image::PixelLease,
    region: moli_image::RasterRegion,
    resources: &mut crate::raster::RasterPaintResources,
) -> moli_image::PixelLease {
    let stride = pixels.width as usize * 4;
    let x = region.x as usize * 4;
    let width = region.width as usize * 4;
    let bytes = width * region.height as usize;
    if resources.reserve(bytes).is_err() {
        return pixels;
    }
    let mut rgba = Vec::with_capacity(bytes);
    for row in pixels
        .rgba
        .chunks_exact(stride)
        .skip(region.y as usize)
        .take(region.height as usize)
    {
        rgba.extend_from_slice(&row[x..x + width]);
    }
    std::sync::Arc::new(moli_image::RgbaImage {
        width: region.width,
        height: region.height,
        rgba,
    })
}

pub(super) fn paint_image(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    image: &PaintImage,
    scale: f64,
    input: peniko::kurbo::Rect,
    resources: &mut crate::raster::RasterPaintResources,
) -> Result<(), crate::PaintError> {
    let Some(resource) = snapshot.image(image.image) else {
        return Ok(());
    };
    let Some(destination) = snapshot.pixel_grid().snap_rect(image.destination) else {
        return Ok(());
    };
    let transform = device_transform(image.transform, scale);
    if let Some(rect) = crate::geometry::to_backend_rect(destination) {
        let bounds = transform.transform_rect_bbox(rect);
        if bounds.is_finite() && bounds.expand().intersect(input).is_zero_area() {
            return Ok(());
        }
    }
    let size = resource.dimensions();
    if size.0 == 0 || size.1 == 0 {
        return Ok(());
    }
    let place = |(w, h): (u32, u32)| {
        transform
            * (Affine::translate((f64::from(destination.x), f64::from(destination.y)))
                * Affine::scale_non_uniform(
                    f64::from(destination.width) / f64::from(w),
                    f64::from(destination.height) / f64::from(h),
                ))
    };
    let (pixels, placement) = if let moli_layout::PaintImageResource::Source(source) = resource
        && let Some(region) = visible_region(place(size), size, image.sampling, input)
    {
        let Some(pixels) = source.pixels_for_region(region)? else {
            return Ok(());
        };
        let level = (size.0 / region.divisor, size.1 / region.divisor);
        let pixels = if (pixels.width, pixels.height) == level {
            window_pixels(pixels, region, resources)
        } else {
            pixels
        };
        let placement = if (pixels.width, pixels.height) == (region.width, region.height) {
            place(level) * Affine::translate((f64::from(region.x), f64::from(region.y)))
        } else {
            place((pixels.width, pixels.height))
        };
        (pixels, placement)
    } else {
        let stretch = raster_scale(
            transform,
            size,
            (f64::from(destination.width), f64::from(destination.height)),
            image.sampling,
        );
        let Some(pixels) = resource.pixels_at_scale(stretch)? else {
            return Ok(());
        };
        if pixels.width == 0 || pixels.height == 0 {
            return Ok(());
        }
        let placement = place((pixels.width, pixels.height));
        (pixels, placement)
    };
    let brush = raster_brush(pixels, image.sampling, Extend::Pad, Extend::Pad);
    scene.draw_image(brush.as_ref(), placement);
    Ok(())
}

pub(crate) fn raster_brush(
    image: moli_image::PixelLease,
    sampling: PaintImageSampling,
    x_extend: Extend,
    y_extend: Extend,
) -> ImageBrush {
    ImageBrush {
        image: ImageData {
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: image.width,
            height: image.height,
            data: Blob::new(image),
        },
        sampler: ImageSampler {
            x_extend,
            y_extend,
            quality: match sampling {
                PaintImageSampling::Nearest => ImageQuality::Low,
                PaintImageSampling::Linear => ImageQuality::Medium,
            },
            alpha: 1.0,
        },
    }
}

pub(crate) fn svg_image_snapshot(
    snapshot: &PaintSnapshot,
    image: &PaintSvgImage,
) -> Option<PaintSnapshot> {
    let (source, transform) = positioned_svg_image(snapshot, image)?;
    Some(svg_scene_snapshot(snapshot, source, transform))
}

pub(crate) fn positioned_svg_image<'a>(
    snapshot: &'a PaintSnapshot,
    image: &PaintSvgImage,
) -> Option<(&'a std::sync::Arc<SvgPaintScene>, LayoutTransform2D)> {
    let source = &snapshot.svg_image(image.image)?.image;
    let destination = snapshot.pixel_grid().snap_rect(image.destination)?;
    let size = source.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let transform = image
        .transform
        .concatenate(LayoutTransform2D::translation(destination.x, destination.y))
        .concatenate(LayoutTransform2D::scale(
            f64::from(destination.width) / f64::from(size.width),
            f64::from(destination.height) / f64::from(size.height),
        ));
    Some((source, transform))
}

pub(crate) fn svg_scene_snapshot(
    snapshot: &PaintSnapshot,
    svg: &SvgPaintScene,
    transform: LayoutTransform2D,
) -> PaintSnapshot {
    let mut image = PaintSnapshot::new(snapshot.viewport, PaintColor::TRANSPARENT);
    svg.paint_image(&mut image, transform);
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raster_stretch_follows_the_most_magnified_direction() {
        let scale = |transform| {
            raster_scale(
                transform,
                (200, 100),
                (50., 10.),
                PaintImageSampling::Linear,
            )
        };
        assert_eq!(scale(Affine::scale_non_uniform(1., 4.)), 0.4);
        assert!((scale(Affine::rotate(0.37)) * 4. - 1.).abs() < 1e-12);
        assert!(
            (scale(Affine::new([1., 0., 2.5, 2.5, 20., -100.])) - (5_f64.sqrt() + 1.) / 8.).abs()
                < 1e-12
        );
        assert_eq!(scale(Affine::scale(-4.)), 1.);
    }
}
