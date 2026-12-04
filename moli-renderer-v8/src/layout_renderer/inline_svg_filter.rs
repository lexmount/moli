use cssparser::Parser;
use moli_layout::{
    LayoutPoint, LayoutRect, PaintFilter,
    svg::{SvgFilter, SvgViewport, resolve_svg_length},
};
use moli_svg::{SvgAttributeState, SvgGeometryBox, SvgLengthUnit, SvgPropertyId, SvgValue};

use super::inline_svg_gradient::{computed_svg_color, svg_fragment_target};
use crate::{
    document_runtime::DomHandle,
    dom::native::{Element, SvgElementRef},
    native_bridge::element::StyleObservation,
};

pub(super) fn svg_filter(
    reads: &mut StyleObservation<'_>,
    consumer: DomHandle,
    raw: &str,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<SvgFilter> {
    let dom = reads.runtime().dom_host();
    let mut parser = Parser::new(raw);
    let reference = parser.expect_url().ok()?;
    if !parser.is_exhausted() {
        return None;
    }
    let document = dom
        .svg_use_source_for_node(consumer)
        .map(|(document, _)| document)
        .or_else(|| dom.owner_document_handle(consumer))?;
    let document = dom.node(document)?.as_document()?;
    let reference = if let Some(fragment) = reference.strip_prefix('#') {
        let mut url = document.url().clone();
        url.set_fragment(Some(fragment));
        url
    } else {
        document.base_url().join(&reference).ok()?
    };
    let source = svg_fragment_target(dom, consumer, &reference)?;
    let filter = dom.svg_element(source)?;
    let tag = dom
        .element(source)
        .filter(|tag| tag.is_svg_element("filter"))?;
    if tag.svg_href().is_some()
        || tag
            .attribute_ns("", "primitiveUnits")
            .is_some_and(|units| units != "userSpaceOnUse")
    {
        return None;
    }
    let region = svg_effect_region(
        filter,
        tag.attribute_ns("", "filterUnits"),
        viewport,
        bounds,
    )?;
    let primitives = dom.child_handles(source).filter(|&node| {
        dom.element(node).is_some_and(|tag| {
            !tag.is_svg_element("title")
                && !tag.is_svg_element("desc")
                && !tag.is_svg_element("metadata")
        })
    });
    let mut effects = Vec::new();
    let mut previous = Some("SourceGraphic");
    for primitive_handle in primitives {
        let primitive = dom.element(primitive_handle)?;
        if effects.len() >= 32
            || primitive
                .attribute_ns("", "in")
                .is_some_and(|input| Some(input.trim()) != previous)
            || primitive
                .attribute_ns("", "edgeMode")
                .is_some_and(|mode| mode != "none")
            || ["x", "y", "width", "height"]
                .into_iter()
                .any(|property| primitive.attribute_ns("", property).is_some())
        {
            return None;
        }
        effects.push(svg_filter_primitive(reads, primitive_handle, primitive)?);
        previous = primitive.attribute_ns("", "result").map(str::trim);
    }
    (!effects.is_empty()).then(|| SvgFilter {
        region,
        effects: effects.into(),
    })
}

fn svg_filter_primitive(
    reads: &mut StyleObservation<'_>,
    primitive_handle: DomHandle,
    primitive: &Element,
) -> Option<PaintFilter> {
    Some(match primitive.local_name() {
        "feGaussianBlur" => PaintFilter::Blur(isotropic_deviation(primitive, 0.0)?),
        "feOffset" => PaintFilter::Offset(LayoutPoint::new(
            filter_number(primitive, "dx", 0.0)?,
            filter_number(primitive, "dy", 0.0)?,
        )),
        "feDropShadow" => {
            let computed = reads.svg_computed_values(primitive_handle)?;
            let color = computed_svg_color(
                &computed,
                computed.clone_flood_color(),
                computed.clone_flood_opacity(),
            );
            PaintFilter::DropShadow {
                offset: LayoutPoint::new(
                    filter_number(primitive, "dx", 2.0)?,
                    filter_number(primitive, "dy", 2.0)?,
                ),
                blur_radius: isotropic_deviation(primitive, 2.0)?,
                color,
            }
        }
        "feColorMatrix" => {
            use style::computed_values::color_interpolation_filters::T;
            let computed = reads.svg_computed_values(primitive_handle)?;
            if computed.clone_color_interpolation_filters() != T::Srgb {
                return None;
            }
            match primitive.attribute_ns("", "type")? {
                "saturate" => {
                    let amount = filter_number(primitive, "values", 1.0)?;
                    if amount < 0.0 {
                        return None;
                    }
                    PaintFilter::Saturate(amount)
                }
                "hueRotate" => {
                    PaintFilter::HueRotate(filter_number(primitive, "values", 0.0)?.to_radians())
                }
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn filter_number(element: &Element, name: &str, initial: f32) -> Option<f32> {
    let Some(raw) = element.attribute_ns("", name) else {
        return Some(initial);
    };
    let number = moli_svg::parse_number(raw)? as f32;
    number.is_finite().then_some(number)
}

fn isotropic_deviation(primitive: &Element, initial: f32) -> Option<f32> {
    let Some(raw) = primitive.attribute_ns("", "stdDeviation") else {
        return Some(initial);
    };
    let radius = moli_svg::parse_number_list(raw)?;
    let radius = match radius.as_slice() {
        [radius] => *radius,
        [x, y] if x == y => *x,
        _ => return None,
    } as f32;
    (radius.is_finite() && radius >= 0.0).then_some(radius)
}

pub(super) fn svg_effect_region(
    element: SvgElementRef<'_>,
    units: Option<&str>,
    viewport: SvgViewport,
    bounds: SvgGeometryBox,
) -> Option<LayoutRect> {
    let object_bounds = match units {
        None | Some("objectBoundingBox") => true,
        Some("userSpaceOnUse") => false,
        Some(_) => return None,
    };
    let (space, x_origin, y_origin) = if object_bounds {
        (
            SvgViewport::new(bounds.width, bounds.height),
            bounds.x,
            bounds.y,
        )
    } else {
        (viewport, 0.0, 0.0)
    };
    let coordinate = |property: SvgPropertyId, default: f64| {
        let basis = space.percentage_basis(property.name().local_name);
        match element.base_value(property)? {
            SvgAttributeState::Missing => Some(default * basis),
            SvgAttributeState::Valid(SvgValue::Length(length)) => {
                match (object_bounds, length.unit) {
                    (true, SvgLengthUnit::Number) => Some(length.value * basis),
                    (true, SvgLengthUnit::Percentage) | (false, _) => {
                        resolve_svg_length(length.value, length.unit, basis, Default::default())
                    }
                    (true, _) => None,
                }
            }
            _ => None,
        }
    };
    let x = x_origin + coordinate(SvgPropertyId::X, -0.1)?;
    let y = y_origin + coordinate(SvgPropertyId::Y, -0.1)?;
    let width = coordinate(SvgPropertyId::Width, 1.2)?;
    let height = coordinate(SvgPropertyId::Height, 1.2)?;
    let [x, y, width, height] = [x, y, width, height].map(|value| value as f32);
    if width <= 0.0 || height <= 0.0 || ![x, y, width, height].into_iter().all(f32::is_finite) {
        return None;
    }
    Some(LayoutRect::new(x, y, width, height))
}
