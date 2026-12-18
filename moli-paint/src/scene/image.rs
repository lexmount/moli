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

pub(super) fn paint_image(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    image: &PaintImage,
    scale: f64,
    input: peniko::kurbo::Rect,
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
    let Some(pixels) = resource
        .pixels()
        .map_err(|_| crate::PaintError::ImageUnavailable)?
    else {
        return Ok(());
    };
    if pixels.width == 0 || pixels.height == 0 {
        return Ok(());
    }
    let brush = raster_brush(&pixels, image.sampling, Extend::Pad, Extend::Pad);
    let image_to_destination =
        Affine::translate((f64::from(destination.x), f64::from(destination.y)))
            * Affine::scale_non_uniform(
                f64::from(destination.width) / f64::from(pixels.width),
                f64::from(destination.height) / f64::from(pixels.height),
            );
    scene.draw_image(brush.as_ref(), transform * image_to_destination);
    Ok(())
}

pub(crate) fn raster_brush(
    image: &std::sync::Arc<moli_image::RgbaImage>,
    sampling: PaintImageSampling,
    x_extend: Extend,
    y_extend: Extend,
) -> ImageBrush {
    ImageBrush {
        image: ImageData {
            data: Blob::new(image.clone()),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: image.width,
            height: image.height,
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
