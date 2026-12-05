use std::{collections::HashMap, sync::Arc};

use crate::{
    LayoutPoint, LayoutRect, PaintBlendMode, PaintFilter,
    svg::{
        SvgFilter, SvgFilterColorTransform, SvgFilterComposite, SvgFilterGraph, SvgFilterInput,
        SvgFilterNode, SvgFilterOperation, SvgViewport, resolve_svg_length,
    },
};
use cssparser::Parser;
use moli_svg::{
    SvgAttributeState, SvgElementKind, SvgGeometryBox, SvgLengthUnit, SvgPropertyId, SvgValue,
};

use super::{SvgElement, SvgLayoutSource, SvgReference, gradient::computed_svg_color};

pub(super) fn svg_filter<S: SvgLayoutSource>(
    reads: &S,
    consumer: S::NodeId,
    raw: &str,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<SvgFilter> {
    let mut parser = Parser::new(raw);
    let reference = parser.expect_url().ok()?;
    if !parser.is_exhausted() {
        return None;
    }
    let source = reads.resolve_reference(consumer, SvgReference::Href(&reference))?;
    let filter = SvgElement::new(reads, source)
        .filter(|element| element.descriptor().kind == SvgElementKind::Filter)?;
    if filter.href().is_some() {
        return None;
    }
    let region = svg_effect_region(&filter, filter.attribute("filterUnits"), viewport, bounds)?;
    let primitives = reads
        .children(source)
        .filter(|&node| {
            reads.descriptor(node).is_some_and(|descriptor| {
                !matches!(
                    descriptor.kind,
                    SvgElementKind::Title | SvgElementKind::Desc | SvgElementKind::Metadata
                )
            })
        })
        .take(33)
        .collect::<Vec<_>>();
    if primitives.is_empty() || primitives.len() > 32 {
        return None;
    }
    let primitive_units = filter
        .attribute("primitiveUnits")
        .unwrap_or("userSpaceOnUse");
    let graph = filter_graph(
        reads,
        &primitives,
        primitive_units,
        viewport,
        bounds,
        region,
    )?;
    let effect = match graph.nodes() {
        [
            SvgFilterNode {
                operation:
                    SvgFilterOperation::Blur {
                        input: SvgFilterInput::SourceGraphic,
                        sigma,
                    },
                region: subregion,
                linear_rgb: false,
            },
        ] if *subregion == region => PaintFilter::Blur(*sigma),
        _ => PaintFilter::SvgGraph(Arc::new(graph)),
    };
    Some(SvgFilter {
        region,
        effects: [effect].into(),
    })
}

fn filter_number(
    element: &SvgElement<'_, impl SvgLayoutSource>,
    name: &str,
    initial: f32,
) -> Option<f32> {
    let Some(raw) = element.attribute(name) else {
        return Some(initial);
    };
    let number = moli_svg::parse_number(raw)? as f32;
    number.is_finite().then_some(number)
}

fn isotropic_deviation(
    primitive: &SvgElement<'_, impl SvgLayoutSource>,
    initial: f32,
) -> Option<f32> {
    let Some(raw) = primitive.attribute("stdDeviation") else {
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

fn filter_graph<S: SvgLayoutSource>(
    reads: &S,
    primitives: &[S::NodeId],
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
    let mut names = HashMap::new();
    let mut nodes: Vec<SvgFilterNode> = Vec::new();
    for &handle in primitives {
        let primitive = SvgElement::new(reads, handle)?;
        let previous = nodes
            .len()
            .checked_sub(1)
            .map_or(SvgFilterInput::SourceGraphic, SvgFilterInput::Result);
        let input = |name| match name {
            None => previous,
            Some("SourceGraphic") => SvgFilterInput::SourceGraphic,
            Some("SourceAlpha") => SvgFilterInput::SourceAlpha,
            Some("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint") => {
                SvgFilterInput::Transparent
            }
            Some(name) => names.get(name).copied().unwrap_or(previous),
        };
        let primary = input(primitive.attribute("in").map(str::trim));
        let secondary = || input(primitive.attribute("in2").map(str::trim));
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
                (f64::from(filter_number(&primitive, "dx", initial)?) * scale[0]) as f32,
                (f64::from(filter_number(&primitive, "dy", initial)?) * scale[1]) as f32,
            ))
        };
        let sigma = |initial| {
            Some(
                (f64::from(isotropic_deviation(&primitive, initial)?) * scale[0].max(scale[1]))
                    as f32,
            )
        };
        let operation = match primitive.descriptor().kind {
            SvgElementKind::FeGaussianBlur => {
                if primitive
                    .attribute("edgeMode")
                    .is_some_and(|value| value != "none")
                {
                    return None;
                }
                SvgFilterOperation::Blur {
                    input: primary,
                    sigma: sigma(0.0)?,
                }
            }
            SvgElementKind::FeOffset => SvgFilterOperation::Offset {
                input: primary,
                offset: offset(0.0)?,
            },
            SvgElementKind::FeDropShadow => SvgFilterOperation::DropShadow {
                input: primary,
                offset: offset(2.0)?,
                sigma: sigma(2.0)?,
                color: flood(),
            },
            SvgElementKind::FeFlood => SvgFilterOperation::Flood(flood()),
            SvgElementKind::FeColorMatrix => SvgFilterOperation::Color {
                input: primary,
                operation: color_transform(&primitive)?,
            },
            SvgElementKind::FeMerge => SvgFilterOperation::Merge(
                reads
                    .children(handle)
                    .filter(|&child| {
                        reads
                            .descriptor(child)
                            .is_some_and(|node| node.kind == SvgElementKind::FeMergeNode)
                    })
                    .map(|child| input(reads.attribute(child, "", "in").map(str::trim)))
                    .take(128)
                    .collect(),
            ),
            SvgElementKind::FeComposite => SvgFilterOperation::Composite {
                inputs: [primary, secondary()],
                operation: match primitive.attribute("operator").unwrap_or("over") {
                    "over" => SvgFilterComposite::Over,
                    "in" => SvgFilterComposite::In,
                    "out" => SvgFilterComposite::Out,
                    "atop" => SvgFilterComposite::Atop,
                    "xor" => SvgFilterComposite::Xor,
                    "arithmetic" => SvgFilterComposite::Arithmetic([
                        filter_number(&primitive, "k1", 0.0)?,
                        filter_number(&primitive, "k2", 0.0)?,
                        filter_number(&primitive, "k3", 0.0)?,
                        filter_number(&primitive, "k4", 0.0)?,
                    ]),
                    _ => return None,
                },
            },
            SvgElementKind::FeBlend => SvgFilterOperation::Blend {
                inputs: [primary, secondary()],
                mode: blend_mode(primitive.attribute("mode").unwrap_or("normal"))?,
            },
            _ => return None,
        };
        let position = |name, axis, default, translate| -> Option<f32> {
            let Some(raw) = primitive.attribute(name) else {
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
            .attribute("result")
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
    SvgFilterGraph::new(region, nodes)
}

fn color_transform(
    primitive: &SvgElement<'_, impl SvgLayoutSource>,
) -> Option<SvgFilterColorTransform> {
    use SvgFilterColorTransform::*;
    let raw = primitive.attribute("values");
    Some(match primitive.attribute("type").unwrap_or("matrix") {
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
    })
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
    element: &SvgElement<'_, impl SvgLayoutSource>,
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
