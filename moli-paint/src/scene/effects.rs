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
use anyrender::{
    Filter,
    filters::{EdgeMode, FilterEffect, color_transformation::ColorMatrix},
};
use moli_layout::PaintFilter;
use peniko::kurbo::{Affine, Rect};

fn filter_effect(
    filter: &PaintFilter,
    bounds: Rect,
    backdrop: Option<Affine>,
) -> Option<FilterEffect> {
    let sigma = |radius| {
        let radius = finite_nonnegative(radius);
        let Some(transform) = backdrop else {
            return radius;
        };
        // Limit the transformed panel, independent of the screenshot crop.
        // Vello projects blur onto each axis and uses one averaged kernel for shadows.
        let region = transform.transform_rect_bbox(bounds).expand();
        let limit = region.width().max(region.height()).min(128.);
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let (x, y) = (a.hypot(c), b.hypot(d));
        let scale = if matches!(filter, PaintFilter::DropShadow { .. }) {
            (x + y) * 0.5
        } else {
            x.max(y)
        };
        if scale > 0. {
            radius.min((limit / scale) as f32)
        } else {
            0.
        }
    };
    let mut effect = match *filter {
        PaintFilter::Blur(radius) => FilterEffect::blur(sigma(radius)),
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
            sigma(blur_radius),
            super::to_backend_color(color),
        ),
        _ => FilterEffect::ColorMatrix(color_matrix(filter)?),
    };
    if backdrop.is_some()
        && let FilterEffect::GaussianBlur(blur) = &mut effect
    {
        blur.edge_mode = EdgeMode::Mirror;
    }
    Some(effect)
}

fn filter_graph(filters: &[PaintFilter], bounds: Rect, backdrop: Option<Affine>) -> Option<Filter> {
    let convert = |filter| filter_effect(filter, bounds, backdrop);
    Some(match filters {
        [filter] => Filter::single(convert(filter)?, bounds),
        _ => Filter::linear_list(
            filters.iter().map(convert).collect::<Option<Vec<_>>>()?,
            bounds,
        ),
    })
}

pub(crate) fn backdrop_filter(
    filters: &[PaintFilter],
    ancestor_layers: usize,
    bounds: Rect,
    transform: Affine,
) -> Option<Filter> {
    let mut graph = filter_graph(filters, bounds, Some(transform))?;
    graph.backdrop_ancestors = ancestor_layers;
    anyrender_vello_cpu::supports_backdrop_filter(&graph).then_some(graph)
}

pub(crate) fn backend_filter(filters: &[PaintFilter], bounds: Rect) -> Option<Filter> {
    #[cfg(test)]
    if FORCE_SOFTWARE.get()
        && let [filter] = filters
        && color_matrix(filter).is_some()
    {
        return None;
    }
    let graph = filter_graph(filters, bounds, None)?;
    anyrender_vello_cpu::supports_filter(&graph).then_some(graph)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FORCE_SOFTWARE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn color_matrix(filter: &PaintFilter) -> Option<ColorMatrix> {
    let matrix = match *filter {
        PaintFilter::Brightness(amount) => ColorMatrix::brightness(amount),
        PaintFilter::Contrast(amount) => ColorMatrix::contrast(amount),
        PaintFilter::Grayscale(amount) => ColorMatrix::grayscale(amount),
        PaintFilter::HueRotate(angle) => ColorMatrix::hue_rotate(angle),
        PaintFilter::Invert(amount) => ColorMatrix::invert(amount),
        PaintFilter::Opacity(amount) => ColorMatrix::opacity(amount),
        PaintFilter::Saturate(amount) => ColorMatrix::saturate(amount),
        PaintFilter::Sepia(amount) => ColorMatrix::sepia(amount),
        _ => return None,
    };
    Some(matrix)
}
