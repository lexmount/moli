use cssparser::Parser;
use moli_layout::{
    LayoutRect, PaintFilter,
    svg::{SvgFilter, SvgViewport, resolve_svg_length},
};
use moli_svg::{SvgAttributeState, SvgGeometryBox, SvgLengthUnit, SvgPropertyId, SvgValue};

use super::inline_svg_gradient::svg_fragment_target;
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, SvgElementRef},
};

pub(super) fn svg_shape_filter(
    dom: &DomHost,
    consumer: DomHandle,
    raw: &str,
    viewport: SvgViewport,
    geometry: &moli_svg::SvgGeometryElement,
) -> Option<SvgFilter> {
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
        moli_svg::bounding_box_for_element(geometry)?,
    )?;
    let mut primitives = dom
        .child_handles(source)
        .filter_map(|child| dom.element(child))
        .filter(|tag| !tag.is_svg_element("title") && !tag.is_svg_element("desc"));
    let primitive = primitives
        .next()
        .filter(|tag| tag.is_svg_element("feGaussianBlur"))?;
    if primitives.next().is_some()
        || primitive
            .attribute_ns("", "in")
            .is_some_and(|input| input != "SourceGraphic")
        || primitive
            .attribute_ns("", "edgeMode")
            .is_some_and(|mode| mode != "none")
        || ["x", "y", "width", "height"]
            .into_iter()
            .any(|property| primitive.attribute_ns("", property).is_some())
    {
        return None;
    }
    let radius = primitive
        .attribute_ns("", "stdDeviation")
        .map_or_else(|| Some(vec![0.0]), moli_svg::parse_number_list)?;
    let radius = match radius.as_slice() {
        [radius] => *radius,
        [x, y] if x == y => *x,
        _ => return None,
    } as f32;
    if !radius.is_finite() || radius < 0.0 {
        return None;
    }
    Some(SvgFilter {
        region,
        effect: PaintFilter::Blur(radius),
    })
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
