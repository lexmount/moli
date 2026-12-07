// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Lower supported CSS filters to AnyRender commands.

use crate::geometry::{finite_nonnegative, finite_or_zero};
use anyrender::{Filter, filters::FilterEffect};
use moli_layout::PaintFilter;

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
