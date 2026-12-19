// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Lower owned paint fragments into AnyRender commands for CPU and PDF consumers.
//! This module records/draws primitives; the consumer chooses whether to rasterize them.

mod border;
mod brush;
mod effects;
mod image;
mod text;
pub(crate) mod tiles;

use crate::geometry::{device_transform, finite_or_zero, to_backend_shape};
use crate::raster::{RasterPaintResources, paint_box_shadow, paint_svg_image};
use anyrender::PaintScene;
use border::paint_border;
use brush::{paint_fill, paint_stroke};
pub(crate) use effects::backend_filter;
use image::paint_image;
pub(crate) use image::{
    positioned_svg_image, raster_brush, svg_image_snapshot, svg_scene_snapshot,
};
use moli_layout::{PaintBlendMode, PaintColor, PaintCompositeMode, PaintFragment, PaintSnapshot};
use peniko::kurbo::Rect;
use peniko::{BlendMode, Color, Compose, Mix};
use std::sync::Arc;
#[cfg(feature = "pdf")]
pub(crate) use text::text_decoration_bounds;
use text::{paint_glyph_run, paint_text_decoration, paint_text_shadow};

pub(crate) fn paint_fragment(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    scale: f64,
    output: Rect,
    input: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), crate::PaintError> {
    match fragment {
        PaintFragment::PushLayer {
            opacity,
            blend_mode,
            composite,
            clip,
            transform,
            filter,
        } => {
            let clip = to_backend_shape(clip);
            let blend = to_backend_blend_mode(*blend_mode, *composite);
            let filter = filter.as_ref().and_then(backend_filter).map(Arc::new);
            let opacity = sanitize_unit(*opacity);
            // Preserve PushLayer isolation when Vello CPU would use only a clip.
            // This guard is adapted from Blitz's destination mask compositing.
            let opacity = if opacity == 1.0 && blend == BlendMode::default() && filter.is_none() {
                1.0 - f32::EPSILON
            } else {
                opacity
            };
            scene.push_layer(
                blend,
                opacity,
                device_transform(*transform, scale),
                &clip,
                filter,
                None,
            );
        }
        PaintFragment::PushClip { shape, transform } => {
            let shape = to_backend_shape(shape);
            scene.push_clip_layer(device_transform(*transform, scale), &shape);
        }
        PaintFragment::PopLayer => scene.pop_layer(),
        PaintFragment::Fill {
            shape,
            brush,
            transform,
            fill_rule,
        } => {
            let shape = to_backend_shape(shape);
            let rule = match fill_rule {
                moli_layout::PaintFillRule::NonZero => peniko::Fill::NonZero,
                moli_layout::PaintFillRule::EvenOdd => peniko::Fill::EvenOdd,
            };
            paint_fill(
                scene,
                &shape,
                brush,
                device_transform(*transform, scale),
                rule,
            );
        }
        PaintFragment::Stroke(stroke) => paint_stroke(scene, stroke, scale),
        PaintFragment::Border {
            fallback_for,
            rect,
            widths,
            colors,
            styles,
            radii,
            transform,
        } => {
            let transform = device_transform(*transform, scale);
            if let Some(id) = fallback_for {
                if let Some(rect) = crate::geometry::to_backend_rect(*rect) {
                    let bounds = transform.transform_rect_bbox(rect);
                    if bounds.is_finite() && bounds.expand().intersect(input).is_zero_area() {
                        return Ok(());
                    }
                }
                let resource = snapshot
                    .image(*id)
                    .ok_or(crate::PaintError::MissingImageResource { index: id.index() })?;
                if resource
                    .pixels()
                    .map_err(|_| crate::PaintError::ImageUnavailable)?
                    .is_some()
                {
                    return Ok(());
                }
            }
            paint_border(
                scene,
                *rect,
                *widths,
                *colors,
                *styles,
                *radii,
                transform,
                snapshot.pixel_grid(),
                resources.fill_rounded_borders,
            );
        }
        PaintFragment::BoxShadow(shadow) => {
            paint_box_shadow(scene, shadow, scale, input, resources)?;
        }
        PaintFragment::TextDecoration(decoration) => {
            paint_text_decoration(scene, decoration, scale)
        }
        PaintFragment::TextShadow(shadow) => paint_text_shadow(scene, snapshot, shadow, scale),
        PaintFragment::GlyphRun(run) => paint_glyph_run(scene, snapshot, run, run.color, scale),
        PaintFragment::Image(image) => paint_image(scene, snapshot, image, scale, input)?,
        PaintFragment::SvgImage(image) => {
            paint_svg_image(scene, snapshot, image, scale, input, resources)?
        }
        PaintFragment::Tiles(tiles) => {
            tiles::paint_tiles(scene, snapshot, tiles, scale, output, input, resources)?
        }
    }
    Ok(())
}

pub(crate) fn to_backend_blend_mode(
    mode: PaintBlendMode,
    composite: PaintCompositeMode,
) -> BlendMode {
    if mode == PaintBlendMode::PlusLighter && composite == PaintCompositeMode::SrcOver {
        return Compose::PlusLighter.into();
    }
    let mix = match mode {
        PaintBlendMode::PlusLighter | PaintBlendMode::Normal => Mix::Normal,
        PaintBlendMode::Multiply => Mix::Multiply,
        PaintBlendMode::Screen => Mix::Screen,
        PaintBlendMode::Overlay => Mix::Overlay,
        PaintBlendMode::Darken => Mix::Darken,
        PaintBlendMode::Lighten => Mix::Lighten,
        PaintBlendMode::ColorDodge => Mix::ColorDodge,
        PaintBlendMode::ColorBurn => Mix::ColorBurn,
        PaintBlendMode::HardLight => Mix::HardLight,
        PaintBlendMode::SoftLight => Mix::SoftLight,
        PaintBlendMode::Difference => Mix::Difference,
        PaintBlendMode::Exclusion => Mix::Exclusion,
        PaintBlendMode::Hue => Mix::Hue,
        PaintBlendMode::Saturation => Mix::Saturation,
        PaintBlendMode::Color => Mix::Color,
        PaintBlendMode::Luminosity => Mix::Luminosity,
    };
    let compose = match composite {
        PaintCompositeMode::SrcOver => Compose::SrcOver,
        PaintCompositeMode::Clear => Compose::Clear,
        PaintCompositeMode::Copy => Compose::Copy,
        PaintCompositeMode::DestOver => Compose::DestOver,
        PaintCompositeMode::DestIn => Compose::DestIn,
        PaintCompositeMode::DestOut => Compose::DestOut,
        PaintCompositeMode::SrcOut => Compose::SrcOut,
        PaintCompositeMode::SrcIn => Compose::SrcIn,
        PaintCompositeMode::SrcAtop => Compose::SrcAtop,
        PaintCompositeMode::DestAtop => Compose::DestAtop,
        PaintCompositeMode::Xor => Compose::Xor,
        PaintCompositeMode::PlusLighter => Compose::PlusLighter,
    };
    BlendMode::new(mix, compose)
}

pub(crate) fn sanitize_unit(value: f32) -> f32 {
    finite_or_zero(value).clamp(0.0, 1.0)
}

pub(crate) fn to_backend_color(color: PaintColor) -> Color {
    fn sanitize(component: f32) -> f32 {
        if component.is_finite() {
            component.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    Color::new([
        sanitize(color.red),
        sanitize(color.green),
        sanitize(color.blue),
        sanitize(color.alpha),
    ])
}
