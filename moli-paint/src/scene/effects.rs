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
use peniko::kurbo::Rect;

fn filter_effect(filter: &PaintFilter) -> Option<FilterEffect> {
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
        _ => FilterEffect::ColorMatrix(color_matrix(filter)?),
    };
    Some(effect)
}

pub(crate) fn backdrop_filter(
    filters: &[PaintFilter],
    ancestor_layers: usize,
    bounds: Rect,
) -> Option<Filter> {
    let effects = filters
        .iter()
        .map(|filter| {
            let mut effect = filter_effect(filter)?;
            if let FilterEffect::GaussianBlur(blur) = &mut effect {
                blur.edge_mode = anyrender::filters::EdgeMode::Mirror;
            }
            Some(effect)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut graph = Filter::linear_list(effects, bounds);
    graph.backdrop_ancestors = ancestor_layers;
    anyrender_vello_cpu::supports_backdrop_filter(&graph).then_some(graph)
}

pub(crate) fn backend_filter(filters: &[PaintFilter], bounds: Rect) -> Option<Filter> {
    let graph = if let [filter] = filters {
        let effect = filter_effect(filter)?;
        #[cfg(test)]
        if matches!(effect, FilterEffect::ColorMatrix(_)) && FORCE_SOFTWARE.get() {
            return None;
        }
        Filter::single(effect, bounds)
    } else {
        let effects = filters
            .iter()
            .map(filter_effect)
            .collect::<Option<Vec<_>>>()?;
        Filter::linear_list(effects, bounds)
    };
    anyrender_vello_cpu::supports_filter(&graph).then_some(graph)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FORCE_SOFTWARE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn color_matrix(
    filter: &PaintFilter,
) -> Option<anyrender::filters::color_transformation::ColorMatrix> {
    use anyrender::filters::color_transformation::ColorMatrix;

    let matrix = match *filter {
        PaintFilter::Brightness(amount) => rgb_linear_matrix(amount, 0.0),
        PaintFilter::Contrast(amount) => rgb_linear_matrix(amount, -(0.5 * amount) + 0.5),
        PaintFilter::Grayscale(amount) => ColorMatrix::grayscale(amount),
        PaintFilter::HueRotate(angle) => ColorMatrix::hue_rotate(angle),
        PaintFilter::Invert(amount) => rgb_linear_matrix(1.0 - 2.0 * amount, amount),
        PaintFilter::Opacity(amount) => {
            let mut matrix = rgb_linear_matrix(1.0, 0.0);
            matrix.0[18] = amount;
            matrix
        }
        PaintFilter::Saturate(amount) => ColorMatrix::saturate(amount),
        PaintFilter::Sepia(amount) => ColorMatrix::sepia(amount),
        _ => return None,
    };
    Some(matrix)
}

fn rgb_linear_matrix(
    slope: f32,
    intercept: f32,
) -> anyrender::filters::color_transformation::ColorMatrix {
    anyrender::filters::color_transformation::ColorMatrix([
        slope, 0.0, 0.0, 0.0, intercept, 0.0, slope, 0.0, 0.0, intercept, 0.0, 0.0, slope, 0.0,
        intercept, 0.0, 0.0, 0.0, 1.0, 0.0,
    ])
}
