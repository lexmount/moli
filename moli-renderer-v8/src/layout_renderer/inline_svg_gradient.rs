use std::collections::HashSet;

use moli_layout::{
    LayoutPoint, LayoutTransform2D, PaintBrush, PaintColor, PaintGradientColorSpace,
    PaintGradientExtend, PaintGradientInterpolation, PaintGradientStop, PaintLinearGradient,
    PaintRadialGradient,
    svg::{SvgViewport, resolve_svg_length, resolve_svg_transform},
};
use moli_svg::{
    SvgAttributeState, SvgElementKind, SvgGeometryElement, SvgLengthUnit, SvgPropertyId, SvgValue,
};
use style::{
    color::ColorSpace,
    properties::{
        ComputedValues,
        generated::longhands::color_interpolation::computed_value::T as ColorInterpolation,
    },
};

use crate::{
    document_runtime::DomHandle, dom::native::DomHost, native_bridge::element::StyleObservation,
};

pub(super) fn gradient_brush(
    reads: &mut StyleObservation<'_>,
    target: DomHandle,
    viewport: SvgViewport,
    geometry: &SvgGeometryElement,
    opacity: f32,
) -> Option<PaintBrush> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let kind = dom.svg_element(target)?.descriptor().kind;
    if !matches!(
        kind,
        SvgElementKind::LinearGradient | SvgElementKind::RadialGradient
    ) {
        return None;
    }
    let chain = svg_paint_server_chain(dom, target, |kind| {
        matches!(
            kind,
            SvgElementKind::LinearGradient | SvgElementKind::RadialGradient
        )
    })?;
    let raw = |name| {
        chain
            .iter()
            .find_map(|&node| dom.element(node)?.attribute_ns("", name))
    };
    let object_bounds = match raw("gradientUnits") {
        None | Some("objectBoundingBox") => true,
        Some("userSpaceOnUse") => false,
        Some(_) => return None,
    };
    let extend = match raw("spreadMethod") {
        None | Some("pad") => PaintGradientExtend::Pad,
        Some("reflect") => PaintGradientExtend::Reflect,
        Some("repeat") => PaintGradientExtend::Repeat,
        Some(_) => return None,
    };

    let stops = gradient_stops(reads, &chain, opacity)?;
    let last = stops.last()?.color;
    if stops.len() == 1 || stops.iter().all(|stop| stop.color == last) {
        return Some(PaintBrush::Solid(last));
    }
    let gradient_style = reads.svg_computed_values(target)?;
    let interpolation = PaintGradientInterpolation {
        color_space: if gradient_style.clone_color_interpolation() == ColorInterpolation::Linearrgb
        {
            PaintGradientColorSpace::LinearSrgb
        } else {
            PaintGradientColorSpace::Srgb
        },
        ..Default::default()
    };

    let coordinate_space = if object_bounds {
        SvgViewport::new(1.0, 1.0)
    } else {
        viewport
    };
    let transform_source = chain.iter().copied().find(|&node| {
        dom.svg_element(node).is_some_and(|gradient| {
            gradient
                .raw_attribute(SvgPropertyId::GradientTransform)
                .is_some()
        })
    });
    let transform_style = if let Some(node) = transform_source.filter(|&node| node != target) {
        reads.svg_computed_values(node)?
    } else {
        gradient_style.clone()
    };
    let transform = resolve_svg_transform(&transform_style, coordinate_space, || None)?;
    let transform = if object_bounds {
        let bounds = moli_svg::bounding_box_for_element(geometry)?;
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return None;
        }
        LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y])
            .concatenate(transform)
    } else {
        transform
    };

    let font_size = f64::from(gradient_style.clone_font_size().computed_size().px());
    let layout_viewport = runtime.style_viewport();
    let context = moli_css_parse::CssNumericContext {
        font_size_px: Some(font_size),
        viewport_width_px: layout_viewport.width,
        viewport_height_px: layout_viewport.height,
        ..Default::default()
    };
    let length = |property: SvgPropertyId, default: f64| {
        let basis = coordinate_space.percentage_basis(property.name().local_name);
        let value =
            chain
                .iter()
                .find_map(|&node| match dom.svg_element(node)?.base_value(property)? {
                    SvgAttributeState::Valid(SvgValue::Length(length)) => Some(length),
                    _ => None,
                });
        if let Some(length) = value {
            resolve_svg_length(length.value, length.unit, basis, context)
        } else {
            Some(default * basis)
        }
    };
    let radial_focus = |property: SvgPropertyId, fallback| {
        if raw(property.name().local_name).is_some() {
            length(property, 0.0)
        } else {
            Some(fallback)
        }
    };

    if kind == SvgElementKind::LinearGradient {
        let start = [
            length(SvgPropertyId::X1, 0.0)?,
            length(SvgPropertyId::Y1, 0.0)?,
        ];
        let end = [
            length(SvgPropertyId::X2, 1.0)?,
            length(SvgPropertyId::Y2, 0.0)?,
        ];
        let Some((start, end)) = transformed_linear_axis(transform, start, end) else {
            return Some(PaintBrush::Solid(last));
        };
        return Some(PaintBrush::LinearGradient(PaintLinearGradient {
            start,
            end,
            stops,
            extend,
            interpolation,
        }));
    }

    let cx = length(SvgPropertyId::Cx, 0.5)?;
    let cy = length(SvgPropertyId::Cy, 0.5)?;
    let fx = radial_focus(SvgPropertyId::Fx, cx)?;
    let fy = radial_focus(SvgPropertyId::Fy, cy)?;
    let radius = length(SvgPropertyId::R, 0.5)?;
    let focal_radius = length(SvgPropertyId::Fr, 0.0)?;
    if radius == 0.0 {
        return Some(PaintBrush::Solid(last));
    }
    if focal_radius < 0.0 || focal_radius >= radius {
        return None;
    }
    let (fx, fy) = limit_radial_focus(cx, cy, fx, fy, radius - focal_radius);
    let start_center = finite_point(fx, fy)?;
    let end_center = finite_point(cx, cy)?;
    let [start_radius, end_radius] = [focal_radius as f32, radius as f32];
    (start_radius.is_finite() && end_radius.is_finite()).then_some(PaintBrush::RadialGradient(
        PaintRadialGradient {
            start_center,
            start_radius,
            end_center,
            end_radius,
            stops,
            extend,
            interpolation,
            transform,
        },
    ))
}

fn limit_radial_focus(cx: f64, cy: f64, fx: f64, fy: f64, radius: f64) -> (f64, f64) {
    let distance = (fx - cx).hypot(fy - cy);
    if distance >= radius && distance.is_finite() {
        let scale = radius * (1.0 - 1e-6) / distance;
        (cx + (fx - cx) * scale, cy + (fy - cy) * scale)
    } else {
        (fx, fy)
    }
}

fn transformed_linear_axis(
    transform: LayoutTransform2D,
    start: [f64; 2],
    end: [f64; 2],
) -> Option<(LayoutPoint, LayoutPoint)> {
    let gradient = kurbo::Affine::new(transform.coefficients);
    let start = kurbo::Point::new(start[0], start[1]);
    let delta = kurbo::Point::new(end[0], end[1]) - start;
    let [a, b, c, d, _, _] = gradient.inverse().as_coeffs();
    // Transform the gradient normal with the inverse transpose. Transforming
    // both endpoints as points changes the bands under shear or unequal scale.
    let normal = kurbo::Vec2::new(a * delta.x + b * delta.y, c * delta.x + d * delta.y);
    let transformed_start = gradient * start;
    let transformed_end = transformed_start + normal * (delta.hypot2() / normal.hypot2());
    Some((
        finite_point(transformed_start.x, transformed_start.y)?,
        finite_point(transformed_end.x, transformed_end.y)?,
    ))
}

fn finite_point(x: f64, y: f64) -> Option<LayoutPoint> {
    let [x, y] = [x as f32, y as f32];
    (x.is_finite() && y.is_finite()).then_some(LayoutPoint::new(x, y))
}

pub(super) fn svg_paint_server_chain(
    dom: &DomHost,
    start: DomHandle,
    supports: impl Fn(SvgElementKind) -> bool,
) -> Option<Vec<DomHandle>> {
    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut current = start;
    loop {
        if !visited.insert(current) || chain.len() >= 128 {
            return None;
        }
        if !supports(dom.svg_element(current)?.descriptor().kind) {
            return None;
        }
        chain.push(current);
        let element = dom.element(current)?;
        let Some(next) = element
            .svg_href()
            .and_then(|href| svg_href_target(dom, current, href))
        else {
            return Some(chain);
        };
        current = next;
    }
}

pub(super) fn svg_href_target(dom: &DomHost, element: DomHandle, href: &str) -> Option<DomHandle> {
    let owner = dom
        .svg_use_source_for_node(element)
        .map(|(document, _)| document)
        .or_else(|| dom.owner_document_handle(element))?;
    let document = dom.node(owner)?.as_document()?;
    let href = href.trim();
    let base = if href.starts_with('#') {
        document.url()
    } else {
        document.base_url()
    };
    let url = base.join(href).ok()?;
    svg_fragment_target(dom, element, &url)
}

fn gradient_stops(
    reads: &mut StyleObservation<'_>,
    chain: &[DomHandle],
    opacity: f32,
) -> Option<Vec<PaintGradientStop>> {
    let dom = reads.runtime().dom_host();
    let mut stops = Vec::new();
    for &source in chain {
        let mut last = 0.0f32;
        for stop in dom.child_handles(source) {
            let Some(element) = dom
                .element(stop)
                .filter(|element| element.is_svg_element("stop"))
            else {
                continue;
            };
            let offset = element
                .attribute_ns("", "offset")
                .and_then(moli_svg::parse_length)
                .and_then(|length| match length.unit {
                    SvgLengthUnit::Number => Some(length.value),
                    SvgLengthUnit::Percentage => Some(length.value / 100.0),
                    _ => None,
                })
                .unwrap_or_default() as f32;
            last = last.max(offset.clamp(0.0, 1.0));
            let computed = reads.svg_computed_values(stop)?;
            let color = computed_svg_color(
                &computed,
                computed.clone_stop_color(),
                computed.clone_stop_opacity() * opacity,
            );
            stops.push(PaintGradientStop {
                offset: last,
                color,
            });
        }
        if !stops.is_empty() {
            return Some(stops);
        }
    }
    None
}

pub(super) fn computed_svg_color(
    style: &ComputedValues,
    color: style::values::computed::Color,
    opacity: f32,
) -> PaintColor {
    let color = color
        .resolve_to_absolute(&style.clone_color())
        .to_color_space(ColorSpace::Srgb);
    let [red, green, blue, alpha] = *color.raw_components();
    PaintColor::new(red, green, blue, alpha * opacity)
}

pub(super) fn computed_svg_url_target(
    reads: &mut StyleObservation<'_>,
    element: DomHandle,
    style: &ComputedValues,
    reference: &style::values::computed::url::ComputedUrl,
    property: style::properties::LonghandId,
) -> Option<DomHandle> {
    let url = reference.url()?;
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    if let Some(target) = svg_fragment_target(dom, element, url) {
        return Some(target);
    }
    let fragment = url.fragment()?;
    // CSS url(#id) refers to the declaration's tree even when its stylesheet
    // is linked from a different URL. Follow inheritance into the consumer
    // when an SVG instance gets its paint from the host <use>.
    let declaration_target = |node| svg_href_target(dom, node, &format!("#{fragment}"));
    if let Some(local) = runtime.specified_svg_url_is_local(style, property, url) {
        return local.then(|| declaration_target(element)).flatten();
    }
    let parent = |node| {
        dom.assigned_slot_for_node(node).or_else(|| {
            let parent = dom.parent_node(node)?;
            let parent = dom.shadow_root_host(parent).unwrap_or(parent);
            dom.element(parent).map(|_| parent)
        })
    };
    let mut node = element;
    while let Some(ancestor) = parent(node) {
        let style = reads.svg_computed_values(ancestor)?;
        if let Some(local) = runtime.specified_svg_url_is_local(&style, property, url) {
            return local.then(|| declaration_target(ancestor)).flatten();
        }
        node = ancestor;
    }
    None
}

pub(super) fn svg_fragment_target(
    dom: &DomHost,
    element: DomHandle,
    url: &url::Url,
) -> Option<DomHandle> {
    let fragment = percent_encoding::percent_decode_str(url.fragment()?)
        .decode_utf8()
        .ok()?;
    if fragment.is_empty() {
        return None;
    }
    let (document, origin) = dom.svg_use_source_for_node(element).or_else(|| {
        dom.owner_document_handle(element)
            .map(|document| (document, element))
    })?;
    let document_url = dom.node(document)?.as_document()?.url();
    let mut absolute = url.clone();
    absolute.set_fragment(None);
    let mut document_url = document_url.clone();
    document_url.set_fragment(None);
    if absolute != document_url {
        return None;
    }
    if dom.is_svg_use_resource_document(document) {
        return dom.svg_use_resource_target(document, &fragment);
    }
    let scope = dom.containing_shadow_root(origin).unwrap_or(document);
    dom.element_handle_by_id_in_subtree(scope, &fragment)
}
