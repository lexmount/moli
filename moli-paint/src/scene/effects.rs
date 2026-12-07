// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! AnyRender box-shadow and supported filter commands.

use super::to_backend_color;
use crate::geometry::{
    average_radius, finite_nonnegative, finite_or_zero, normalize_radii, outset_radii, rect_path,
    rounded_rect_path, to_backend_rect,
};
use anyrender::PaintScene;
use anyrender::{Filter, filters::FilterEffect};
use moli_layout::{PaintBoxShadow, PaintCornerRadii, PaintFilter};
use peniko::kurbo::{Affine, Rect, Vec2};
use peniko::{Color, Compose, Fill, Mix};
use std::f64::consts::FRAC_1_SQRT_2;

pub(crate) fn paint_box_shadow(
    scene: &mut impl PaintScene,
    shadow: &PaintBoxShadow,
    device_transform: Affine,
) {
    let Some(rect) = to_backend_rect(shadow.rect) else {
        return;
    };
    if shadow.color.alpha <= 0.0 {
        return;
    }
    let spread = finite_or_zero(shadow.spread_radius);
    let spread = if shadow.inset { -spread } else { spread };
    let blur = finite_nonnegative(shadow.blur_radius) as f64;
    // CSS sets sigma to half the blur radius. Vello CPU's analytic shadow
    // uses erf(distance / width), so its width is sqrt(2) times sigma.
    let blur_width = blur * FRAC_1_SQRT_2;
    let offset = Vec2::new(
        f64::from(finite_or_zero(shadow.offset.x)),
        f64::from(finite_or_zero(shadow.offset.y)),
    );
    if spread == 0.0 && blur == 0.0 && offset == Vec2::ZERO {
        return;
    }
    let border_radii = normalize_radii(shadow.radii, rect.width(), rect.height());
    let shadow_rect = rect.inflate(f64::from(spread), f64::from(spread));
    let color = to_backend_color(shadow.color);
    if shadow_rect.width() <= 0.0 || shadow_rect.height() <= 0.0 {
        if shadow.inset {
            let border = rounded_rect_path(rect, border_radii, true);
            scene.fill(Fill::NonZero, device_transform, color, None, &border);
        }
        return;
    }
    let radii = normalize_radii(
        outset_radii(border_radii, spread),
        shadow_rect.width(),
        shadow_rect.height(),
    );
    let transform = device_transform * Affine::translate(offset);

    if shadow.inset {
        let clip = rounded_rect_path(rect, border_radii, true);
        let bounds = rect.inflate(1.0, 1.0);
        // Keep the knockout in an isolated layer so the destination-out
        // operation only removes the shadow color.
        scene.push_layer(
            Mix::Normal,
            1.0 - f32::EPSILON,
            device_transform,
            &clip,
            None,
            None,
        );
        scene.fill(Fill::NonZero, device_transform, color, None, &bounds);
        scene.push_layer(Compose::DestOut, 1.0, device_transform, &bounds, None, None);
        paint_shadow_caster(
            scene,
            shadow_rect,
            radii,
            transform,
            blur_width,
            Color::WHITE,
        );
        scene.pop_layer();
        scene.pop_layer();
    } else {
        let extent = f64::from(spread.max(0.0)) + blur * 4.0 + offset.hypot() + 1.0;
        let outer = rect.inflate(extent, extent);
        let mut clip = rect_path(outer, true);
        clip.extend(rounded_rect_path(rect, border_radii, false));
        scene.push_clip_layer(device_transform, &clip);
        paint_shadow_caster(scene, shadow_rect, radii, transform, blur_width, color);
        scene.pop_layer();
    }
}

fn paint_shadow_caster(
    scene: &mut impl PaintScene,
    rect: Rect,
    radii: PaintCornerRadii,
    transform: Affine,
    blur: f64,
    color: Color,
) {
    if blur == 0.0 {
        let path = rounded_rect_path(rect, radii, true);
        scene.fill(Fill::NonZero, transform, color, None, &path);
    } else {
        scene.draw_box_shadow(transform, rect, color, average_radius(radii), blur);
    }
}

pub(crate) fn backend_filter(filter: &PaintFilter) -> Option<Filter> {
    let effect = match *filter {
        PaintFilter::Blur(radius) => FilterEffect::blur(finite_nonnegative(radius)),
        PaintFilter::Offset(offset) => FilterEffect::Offset(peniko::kurbo::Vec2::new(
            f64::from(finite_or_zero(offset.x)),
            f64::from(finite_or_zero(offset.y)),
        )),
        PaintFilter::DropShadow {
            offset,
            blur_radius,
            color,
        } => FilterEffect::drop_shadow(
            finite_or_zero(offset.x),
            finite_or_zero(offset.y),
            finite_nonnegative(blur_radius),
            super::to_backend_color(color),
        ),
        PaintFilter::Brightness(_)
        | PaintFilter::Contrast(_)
        | PaintFilter::Grayscale(_)
        | PaintFilter::HueRotate(_)
        | PaintFilter::Invert(_)
        | PaintFilter::Opacity(_)
        | PaintFilter::Saturate(_)
        | PaintFilter::Sepia(_)
        | PaintFilter::LuminanceToAlpha { .. }
        | PaintFilter::SvgGraph(_) => return None,
    };
    Some(Filter::single(effect))
}
