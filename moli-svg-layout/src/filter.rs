use std::{collections::HashMap, sync::Arc};

use cssparser::Parser;
use moli_layout::{
    LayoutPoint, LayoutRect, PaintBlendMode, PaintFilter,
    svg::{
        SvgFilter, SvgFilterColorTransform, SvgFilterComposite, SvgFilterGraph, SvgFilterInput,
        SvgFilterNode, SvgFilterOperation, SvgViewport, resolve_svg_length,
    },
};
use moli_svg::{SvgAttributeState, SvgGeometryBox, SvgLengthUnit, SvgPropertyId, SvgValue};

use super::gradient::{computed_svg_color, svg_fragment_target};
use crate::SvgLayoutSource;
use moli_dom::native::{Element, NativeNodeId, SvgElementRef};

pub(super) fn svg_filter(
    reads: &dyn SvgLayoutSource<'_>,
    consumer: NativeNodeId,
    raw: &str,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<SvgFilter> {
    let dom = reads.dom_host();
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
    if tag.svg_href().is_some() {
        return None;
    }
    let region = svg_effect_region(
        filter,
        tag.attribute_ns("", "filterUnits"),
        viewport,
        bounds,
    )?;
    let primitives = dom
        .child_handles(source)
        .filter(|&node| {
            dom.element(node).is_some_and(|tag| {
                !tag.is_svg_element("title")
                    && !tag.is_svg_element("desc")
                    && !tag.is_svg_element("metadata")
            })
        })
        .take(33)
        .collect::<Vec<_>>();
    if primitives.is_empty() || primitives.len() > 32 {
        return None;
    }
    let primitive_units = tag
        .attribute_ns("", "primitiveUnits")
        .unwrap_or("userSpaceOnUse");
    let effects = if primitive_units == "userSpaceOnUse" {
        linear_effects(reads, &primitives)
    } else {
        None
    };
    let effects = match effects {
        Some(effects) => effects.into(),
        None => [PaintFilter::SvgGraph(Arc::new(filter_graph(
            reads,
            &primitives,
            primitive_units,
            viewport,
            bounds,
            region,
        )?))]
        .into(),
    };
    Some(SvgFilter { region, effects })
}

fn linear_effects(
    reads: &dyn SvgLayoutSource<'_>,
    primitives: &[NativeNodeId],
) -> Option<Vec<PaintFilter>> {
    let mut effects = Vec::new();
    let mut previous = Some("SourceGraphic");
    for &primitive_handle in primitives {
        let primitive = reads.dom_host().element(primitive_handle)?;
        if primitive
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
    Some(effects)
}

fn svg_filter_primitive(
    reads: &dyn SvgLayoutSource<'_>,
    primitive_handle: NativeNodeId,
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

fn filter_graph(
    reads: &dyn SvgLayoutSource<'_>,
    primitives: &[NativeNodeId],
    primitive_units: &str,
    viewport: SvgViewport,
    bounds: SvgGeometryBox,
    region: LayoutRect,
) -> Option<SvgFilterGraph> {
    let (units, origin, scale) = match primitive_units {
        "userSpaceOnUse" => ([viewport.width, viewport.height], [0.0, 0.0], [1.0, 1.0]),
        "objectBoundingBox" => (
            [bounds.width, bounds.height],
            [bounds.x, bounds.y],
            [bounds.width, bounds.height],
        ),
        _ => return None,
    };
    let dom = reads.dom_host();
    let mut names = HashMap::new();
    let mut nodes: Vec<SvgFilterNode> = Vec::new();
    for &handle in primitives {
        let primitive = dom.element(handle)?;
        let previous = nodes
            .len()
            .checked_sub(1)
            .map_or(SvgFilterInput::SourceGraphic, SvgFilterInput::Result);
        let input = |name| match name {
            None => previous,
            Some("SourceGraphic") => SvgFilterInput::SourceGraphic,
            Some("SourceAlpha") => SvgFilterInput::SourceAlpha,
            Some(name) => names
                .get(name)
                .copied()
                .unwrap_or(SvgFilterInput::Transparent),
        };
        let primary = input(primitive.attribute_ns("", "in").map(str::trim));
        let secondary = || {
            input(Some(
                primitive
                    .attribute_ns("", "in2")
                    .map(str::trim)
                    .unwrap_or("SourceGraphic"),
            ))
        };
        let computed = reads.svg_computed_values(handle)?;
        let flood = || {
            computed_svg_color(
                &computed,
                computed.clone_flood_color(),
                computed.clone_flood_opacity(),
            )
        };
        let offset = |initial| {
            Some(LayoutPoint::new(
                (f64::from(filter_number(primitive, "dx", initial)?) * scale[0]) as f32,
                (f64::from(filter_number(primitive, "dy", initial)?) * scale[1]) as f32,
            ))
        };
        let sigma = |initial| {
            Some(
                (f64::from(isotropic_deviation(primitive, initial)?) * scale[0].max(scale[1]))
                    as f32,
            )
        };
        let operation = match primitive.local_name() {
            "feGaussianBlur" => {
                if primitive
                    .attribute_ns("", "edgeMode")
                    .is_some_and(|value| value != "none")
                {
                    return None;
                }
                SvgFilterOperation::Blur {
                    input: primary,
                    sigma: sigma(0.0)?,
                }
            }
            "feOffset" => SvgFilterOperation::Offset {
                input: primary,
                offset: offset(0.0)?,
            },
            "feDropShadow" => SvgFilterOperation::DropShadow {
                input: primary,
                offset: offset(2.0)?,
                sigma: sigma(2.0)?,
                color: flood(),
            },
            "feFlood" => SvgFilterOperation::Flood(flood()),
            "feColorMatrix" => SvgFilterOperation::Color {
                input: primary,
                operation: color_transform(primitive)?,
            },
            "feMerge" => SvgFilterOperation::Merge(
                dom.child_handles(handle)
                    .filter_map(|child| {
                        let tag = dom
                            .element(child)
                            .filter(|tag| tag.is_svg_element("feMergeNode"))?;
                        Some(input(tag.attribute_ns("", "in").map(str::trim)))
                    })
                    .take(128)
                    .collect(),
            ),
            "feComposite" => SvgFilterOperation::Composite {
                inputs: [primary, secondary()],
                operation: match primitive.attribute_ns("", "operator").unwrap_or("over") {
                    "over" => SvgFilterComposite::Over,
                    "in" => SvgFilterComposite::In,
                    "out" => SvgFilterComposite::Out,
                    "atop" => SvgFilterComposite::Atop,
                    "xor" => SvgFilterComposite::Xor,
                    "arithmetic" => SvgFilterComposite::Arithmetic([
                        filter_number(primitive, "k1", 0.0)?,
                        filter_number(primitive, "k2", 0.0)?,
                        filter_number(primitive, "k3", 0.0)?,
                        filter_number(primitive, "k4", 0.0)?,
                    ]),
                    _ => return None,
                },
            },
            "feBlend" => SvgFilterOperation::Blend {
                inputs: [primary, secondary()],
                mode: blend_mode(primitive.attribute_ns("", "mode").unwrap_or("normal"))?,
            },
            _ => return None,
        };
        let position = |name, axis, default, translate| -> Option<f32> {
            let Some(raw) = primitive.attribute_ns("", name) else {
                return Some(default);
            };
            let value = moli_svg::parse_length(raw)?;
            let length = match value.unit {
                SvgLengthUnit::Percentage => value.value * units[axis] / 100.0,
                SvgLengthUnit::Number => value.value * scale[axis],
                _ => resolve_svg_length(value.value, value.unit, units[axis], Default::default())?,
            };
            let coordinate = (length + if translate { origin[axis] } else { 0.0 }) as f32;
            coordinate.is_finite().then_some(coordinate)
        };
        let default = operation
            .inputs()
            .iter()
            .try_fold(None, |region: Option<LayoutRect>, input| {
                let SvgFilterInput::Result(index) = *input else {
                    return None;
                };
                let child = nodes[index].region;
                Some(Some(region.map_or(child, |region| region.union(child))))
            })
            .flatten()
            .unwrap_or(region);
        let subregion = LayoutRect::new(
            position("x", 0, default.x, true)?,
            position("y", 1, default.y, true)?,
            position("width", 0, default.width, false)?.max(0.0),
            position("height", 1, default.height, false)?.max(0.0),
        );
        let linear_rgb = computed.clone_color_interpolation_filters()
            != style::computed_values::color_interpolation_filters::T::Srgb;
        if let Some(result) = primitive
            .attribute_ns("", "result")
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            names.insert(result, SvgFilterInput::Result(nodes.len()));
        }
        nodes.push(SvgFilterNode {
            operation,
            region: subregion,
            linear_rgb,
        });
    }
    SvgFilterGraph::new(nodes)
}

fn color_transform(primitive: &Element) -> Option<SvgFilterColorTransform> {
    use SvgFilterColorTransform::*;
    let raw = primitive.attribute_ns("", "values");
    Some(
        match primitive.attribute_ns("", "type").unwrap_or("matrix") {
            "matrix" => Matrix(match raw {
                None => [
                    1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                ],
                Some(values) => {
                    let values: [f64; 20] = moli_svg::parse_number_list(values)?.try_into().ok()?;
                    let values = values.map(|number| number as f32);
                    if values.iter().any(|number| !number.is_finite()) {
                        return None;
                    }
                    values
                }
            }),
            "saturate" => Saturate(filter_number(primitive, "values", 1.0)?.max(0.0)),
            "hueRotate" => HueRotate(filter_number(primitive, "values", 0.0)?.to_radians()),
            "luminanceToAlpha" => LuminanceToAlpha,
            _ => return None,
        },
    )
}

fn blend_mode(value: &str) -> Option<PaintBlendMode> {
    use PaintBlendMode::*;
    Some(match value {
        "normal" => Normal,
        "multiply" => Multiply,
        "screen" => Screen,
        "overlay" => Overlay,
        "darken" => Darken,
        "lighten" => Lighten,
        "color-dodge" => ColorDodge,
        "color-burn" => ColorBurn,
        "hard-light" => HardLight,
        "soft-light" => SoftLight,
        "difference" => Difference,
        "exclusion" => Exclusion,
        "hue" => Hue,
        "saturation" => Saturation,
        "color" => Color,
        "luminosity" => Luminosity,
        _ => return None,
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
