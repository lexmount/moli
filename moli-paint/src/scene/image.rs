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
use peniko::kurbo::Rect;
use peniko::{
    Blob, Extend, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality, ImageSampler,
};

pub(super) fn paint_image(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    image: &PaintImage,
    scale: f64,
) {
    let Some(resource) = snapshot.image(image.image) else {
        return;
    };
    let Some(destination) = snapshot.pixel_grid().snap_rect(image.destination) else {
        return;
    };
    if resource.image.width == 0 || resource.image.height == 0 {
        return;
    }
    let brush = raster_brush(&resource.image, image.sampling, Extend::Pad, Extend::Pad);
    let image_to_destination =
        Affine::translate((f64::from(destination.x), f64::from(destination.y)))
            * Affine::scale_non_uniform(
                f64::from(destination.width) / f64::from(resource.image.width),
                f64::from(destination.height) / f64::from(resource.image.height),
            );
    scene.draw_image(
        brush.as_ref(),
        device_transform(image.transform, scale) * image_to_destination,
    );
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

pub(super) fn paint_svg_image(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    image: &PaintSvgImage,
    scale: f64,
    output: Rect,
    input: Rect,
) -> Result<(), crate::PaintError> {
    if let Some(image) = svg_image_snapshot(snapshot, image) {
        paint_svg_snapshot(scene, &image, scale, output, input)?;
    }
    Ok(())
}

pub(super) fn paint_svg_snapshot(
    scene: &mut impl PaintScene,
    image: &PaintSnapshot,
    scale: f64,
    output: Rect,
    input: Rect,
) -> Result<(), crate::PaintError> {
    for fragment in &image.fragments {
        super::paint_fragment(scene, image, fragment, scale, output, input)?;
    }
    Ok(())
}
