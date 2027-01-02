// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Glyph and decoration commands, including visual shadow replays.

use super::to_backend_color;
use crate::geometry::{device_transform, finite_nonnegative, finite_or_zero};
use anyrender::{Filter, GlyphPixelSnap, PaintScene, filters::FilterEffect};
use moli_layout::{
    PaintColor, PaintFontResource, PaintGlyph, PaintGlyphRun, PaintSnapshot, PaintTextDecoration,
    PaintTextDecorationStyle, PaintTextShadow,
};
use peniko::kurbo::{Affine, BezPath, Cap, Rect, Stroke, Vec2};
use peniko::{Fill, Mix};
use std::sync::Arc;

#[cfg(all(target_os = "ios", target_arch = "aarch64", target_abi = ""))]
mod ios;

pub(crate) fn paint_text_shadow(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    shadow: &PaintTextShadow,
    scale: f64,
) {
    let Some(font) = snapshot.font(shadow.run.font) else {
        return;
    };
    if shadow.color.alpha <= 0.0 {
        return;
    }
    let clip = Rect::new(
        0.0,
        0.0,
        f64::from(snapshot.viewport.css_width),
        f64::from(snapshot.viewport.css_height),
    );
    let blur = finite_nonnegative(shadow.blur_radius) * 0.5;
    if blur > 0.0 {
        scene.push_layer(
            peniko::Fill::NonZero,
            Mix::Normal,
            1.0,
            Affine::scale(scale),
            &clip,
            Some(Arc::new(Filter::single(FilterEffect::blur(blur), clip))),
            None,
        );
    }
    let glyph_transform = backend_glyph_transform(shadow.run.glyph_skew_radians);
    let glyph_embolden = backend_glyph_embolden(shadow.run.glyph_embolden);
    let transform = device_transform(shadow.run.transform, scale);
    let color = to_backend_color(shadow.color);
    #[cfg(all(target_os = "ios", target_arch = "aarch64", target_abi = ""))]
    if let Some(path) = ios::outline(
        font.font.data.id(),
        &shadow.run,
        shadow.offset,
        glyph_transform,
        glyph_embolden,
    ) {
        scene.fill(
            Fill::NonZero,
            transform,
            color,
            None,
            &path,
            anyrender::AntiAliasing::Enabled,
        );
        if blur > 0.0 {
            scene.pop_layer();
        }
        return;
    }
    scene.draw_glyphs(
        &font.font,
        shadow.run.font_size,
        glyph_pixel_snap(glyph_embolden),
        &shadow.run.normalized_coords,
        glyph_embolden,
        Fill::NonZero,
        color,
        1.0,
        transform,
        glyph_transform,
        paintable_glyphs(font, &shadow.run).map(|glyph| anyrender::Glyph {
            id: glyph.id,
            x: glyph.x + finite_or_zero(shadow.offset.x),
            y: glyph.y + finite_or_zero(shadow.offset.y),
        }),
        anyrender::AntiAliasing::Enabled,
    );
    if blur > 0.0 {
        scene.pop_layer();
    }
}

fn paintable_glyphs<'a>(
    font: &PaintFontResource,
    run: &'a PaintGlyphRun,
) -> impl Iterator<Item = &'a PaintGlyph> + Clone + use<'a> {
    let glyph_count = font.glyph_count;
    run.glyphs
        .iter()
        .filter(move |glyph| glyph.id < glyph_count)
}

pub(super) fn paint_glyph_run(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    run: &PaintGlyphRun,
    color: PaintColor,
    scale: f64,
) {
    let Some(font) = snapshot.font(run.font) else {
        return;
    };
    let glyph_transform = backend_glyph_transform(run.glyph_skew_radians);
    let glyph_embolden = backend_glyph_embolden(run.glyph_embolden);
    let transform = device_transform(run.transform, scale);
    let glyphs = || {
        paintable_glyphs(font, run).map(|glyph| anyrender::Glyph {
            id: glyph.id,
            x: glyph.x,
            y: glyph.y,
        })
    };
    let stroke = run.stroke.as_ref().and_then(|stroke| {
        (finite_nonnegative(stroke.width()) > 0.0 && stroke.color.alpha > 0.0)
            .then(|| (stroke, stroke.outline()))
    });
    let stroke_first = stroke
        .as_ref()
        .is_some_and(|(stroke, _)| stroke.paint_first);
    #[cfg(all(target_os = "ios", target_arch = "aarch64", target_abi = ""))]
    if let Some(path) = ios::outline(
        font.font.data.id(),
        run,
        moli_layout::PaintPoint::default(),
        glyph_transform,
        glyph_embolden,
    ) {
        let paint_stroke = |scene: &mut _| {
            if let Some((stroke, outline)) = &stroke {
                PaintScene::stroke(
                    scene,
                    outline.as_ref(),
                    transform,
                    to_backend_color(stroke.color),
                    None,
                    &path,
                    anyrender::AntiAliasing::Enabled,
                );
            }
        };
        if stroke_first {
            paint_stroke(scene);
        }
        scene.fill(
            Fill::NonZero,
            transform,
            to_backend_color(color),
            None,
            &path,
            anyrender::AntiAliasing::Enabled,
        );
        if !stroke_first {
            paint_stroke(scene);
        }
        return;
    }
    // Fill and stroke prepare the same expanded outline. Stroke width remains
    // independent of synthetic weight, preserving both sides of the contour.
    let paint_stroke = |scene: &mut _| {
        if let Some((stroke, outline)) = &stroke {
            PaintScene::draw_glyphs(
                scene,
                &font.font,
                run.font_size,
                GlyphPixelSnap::None,
                &run.normalized_coords,
                glyph_embolden,
                outline.as_ref(),
                to_backend_color(stroke.color),
                1.0,
                transform,
                glyph_transform,
                glyphs(),
                anyrender::AntiAliasing::Enabled,
            );
        }
    };
    if stroke_first {
        paint_stroke(scene);
    }
    scene.draw_glyphs(
        &font.font,
        run.font_size,
        glyph_pixel_snap(glyph_embolden),
        &run.normalized_coords,
        glyph_embolden,
        Fill::NonZero,
        to_backend_color(color),
        1.0,
        transform,
        glyph_transform,
        glyphs(),
        anyrender::AntiAliasing::Enabled,
    );
    if !stroke_first {
        paint_stroke(scene);
    }
}

pub(super) fn paint_text_decoration(
    scene: &mut impl PaintScene,
    decoration: &PaintTextDecoration,
    scale: f64,
) {
    let x = f64::from(finite_or_zero(decoration.x));
    let y = f64::from(finite_or_zero(decoration.y));
    let width = f64::from(finite_nonnegative(decoration.width));
    let thickness = f64::from(finite_nonnegative(decoration.thickness));
    if width <= 0.0 || thickness <= 0.0 || decoration.color.alpha <= 0.0 {
        return;
    }
    let transform = device_transform(decoration.transform, scale);
    let color = to_backend_color(decoration.color);
    match decoration.style {
        PaintTextDecorationStyle::Solid => {
            let rect = Rect::new(x, y - thickness * 0.5, x + width, y + thickness * 0.5);
            scene.fill(
                Fill::NonZero,
                transform,
                color,
                None,
                &rect,
                anyrender::AntiAliasing::Enabled,
            );
        }
        PaintTextDecorationStyle::Double => {
            for center in [y - thickness, y + thickness] {
                let rect = Rect::new(
                    x,
                    center - thickness * 0.5,
                    x + width,
                    center + thickness * 0.5,
                );
                scene.fill(
                    Fill::NonZero,
                    transform,
                    color,
                    None,
                    &rect,
                    anyrender::AntiAliasing::Enabled,
                );
            }
        }
        PaintTextDecorationStyle::Dotted | PaintTextDecorationStyle::Dashed => {
            let mut stroke = Stroke::new(thickness);
            stroke = if decoration.style == PaintTextDecorationStyle::Dotted {
                stroke
                    .with_caps(Cap::Round)
                    .with_dashes(0.0, [thickness * 0.08, thickness * 1.9])
            } else {
                stroke
                    .with_caps(Cap::Butt)
                    .with_dashes(0.0, [thickness * 3.0, thickness * 2.0])
            };
            scene.stroke(
                &stroke,
                transform,
                color,
                None,
                &peniko::kurbo::Line::new((x, y), (x + width, y)),
                anyrender::AntiAliasing::Enabled,
            );
        }
        PaintTextDecorationStyle::Wavy => {
            let amplitude = decoration_wave_amplitude(thickness);
            let half_wave = (thickness * 2.0).max(2.0);
            let mut path = BezPath::new();
            path.move_to((x, y));
            let mut current_x = x;
            let mut high = true;
            while current_x < x + width {
                current_x = (current_x + half_wave).min(x + width);
                path.line_to((current_x, y + if high { -amplitude } else { amplitude }));
                high = !high;
            }
            scene.stroke(
                &Stroke::new(thickness).with_caps(Cap::Round),
                transform,
                color,
                None,
                &path,
                anyrender::AntiAliasing::Enabled,
            );
        }
    }
}

fn decoration_wave_amplitude(thickness: f64) -> f64 {
    (thickness * 1.5).max(1.0)
}

#[cfg(feature = "pdf")]
pub(crate) fn text_decoration_bounds(decoration: &PaintTextDecoration) -> Option<Rect> {
    let width = f64::from(finite_nonnegative(decoration.width));
    let thickness = f64::from(finite_nonnegative(decoration.thickness));
    if width == 0.0 || thickness == 0.0 || decoration.color.alpha <= 0.0 {
        return None;
    }
    let x = f64::from(finite_or_zero(decoration.x));
    let y = f64::from(finite_or_zero(decoration.y));
    // Include the line caps and double-line spacing. Very thin waves still
    // have a minimum amplitude in the painter.
    let mut outset = thickness * 4.0;
    if decoration.style == PaintTextDecorationStyle::Wavy {
        outset = outset.max(decoration_wave_amplitude(thickness) + thickness * 0.5);
    }
    Some(Rect::new(x, y, x + width, y).inflate(outset, outset))
}

pub(crate) fn glyph_pixel_snap(embolden: Vec2) -> GlyphPixelSnap {
    if embolden == Vec2::ZERO {
        GlyphPixelSnap::Hinted
    } else {
        GlyphPixelSnap::None
    }
}

fn backend_glyph_embolden(embolden: moli_layout::PaintPoint) -> Vec2 {
    Vec2::new(
        f64::from(finite_nonnegative(embolden.x)),
        f64::from(finite_nonnegative(embolden.y)),
    )
}

fn backend_glyph_transform(skew_radians: Option<f32>) -> Option<Affine> {
    skew_radians.map(|radians| {
        // A positive Fontique faux-oblique angle means a right lean. AnyRender
        // composes this transform in layout's Y-down space after flipping the
        // glyph outline from font-space Y-up, so preserve the CSS direction by
        // negating the horizontal shear at this boundary.
        Affine::skew(-f64::from(radians).tan(), 0.0)
    })
}

#[cfg(any(test, all(target_os = "ios", target_arch = "aarch64", target_abi = "")))]
fn prepare_native_glyph(mut path: BezPath, transform: Affine, embolden: Vec2) -> BezPath {
    use glifo::FontEmbolden;
    use peniko::kurbo::{Diagonal2, expand_path};

    // Match the raster backend's outline expansion before skew and placement.
    if embolden != Vec2::ZERO {
        let settings = FontEmbolden::new(Diagonal2::new(embolden.x, embolden.y));
        path = expand_path(
            &path,
            settings.amount,
            settings.join,
            settings.miter_limit,
            settings.tolerance,
        );
    }
    path.apply_affine(transform);
    path
}

#[cfg(test)]
mod tests {
    use peniko::kurbo::Shape;

    use super::*;

    #[test]
    fn native_glyph_expands_in_font_space_before_skew_and_placement() {
        let path = Rect::new(0., 0., 10., 8.).to_path(0.1);
        let transform = Affine::translate((20., 30.)) * Affine::skew(-0.5, 0.) * Affine::FLIP_Y;
        let plain = prepare_native_glyph(path.clone(), transform, Vec2::ZERO);
        let bold = prepare_native_glyph(path, transform, Vec2::new(2., 1.));
        assert_eq!(plain.bounding_box(), Rect::new(20., 22., 34., 30.));
        assert_eq!(bold.bounding_box(), Rect::new(17.5, 21., 36.5, 31.));
    }
}
