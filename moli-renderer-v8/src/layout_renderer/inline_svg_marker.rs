use moli_layout::{
    LayoutPoint, LayoutSize, LayoutTransform2D,
    svg::{SvgViewport, resolve_svg_length, svg_stroke_width},
};
use moli_svg::{SvgAttributeState, SvgMarkerVertex, SvgMarkerVertexKind, SvgPropertyId, SvgValue};
use style::properties::LonghandId;

use crate::{document_runtime::DomHandle, native_bridge::element::StyleObservation};

use super::inline_svg::clips_svg_overflow;

pub(super) struct MarkerLayout {
    pub size: LayoutSize,
    pub viewport: SvgViewport,
    pub mapping: LayoutTransform2D,
    pub clip: bool,
    reference: LayoutPoint,
    orientation: MarkerOrient,
    scale: f64,
}

enum MarkerOrient {
    Angle(f64),
    Auto { reverse_start: bool },
}

impl MarkerLayout {
    pub fn placement(&self, vertex: &SvgMarkerVertex) -> LayoutTransform2D {
        let angle = match self.orientation {
            MarkerOrient::Angle(angle) => angle,
            MarkerOrient::Auto { reverse_start } => {
                if reverse_start && vertex.kind == SvgMarkerVertexKind::Start {
                    vertex.angle + std::f64::consts::PI
                } else {
                    vertex.angle
                }
            }
        };
        let (sin, cos) = angle.sin_cos();
        let a = cos * self.scale;
        let b = sin * self.scale;
        let (x, y) = (f64::from(self.reference.x), f64::from(self.reference.y));
        LayoutTransform2D::new([
            a,
            b,
            -b,
            a,
            vertex.point.x - a * x + b * y,
            vertex.point.y - b * x - a * y,
        ])
    }
}

pub(super) fn svg_marker_layout(
    reads: &mut StyleObservation<'_>,
    target: DomHandle,
    viewport: SvgViewport,
    consumer: &style::properties::ComputedValues,
) -> Option<MarkerLayout> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let tag = dom
        .element(target)
        .filter(|tag| tag.is_svg_element("marker"))?;
    let element = dom.svg_element(target)?;
    let definition_style = reads.svg_computed_values(target)?;
    let scale = match tag.attribute_ns("", "markerUnits") {
        Some("userSpaceOnUse") => 1.0,
        None | Some("strokeWidth") => svg_stroke_width(consumer, viewport)?,
        _ => return None,
    };
    let numeric = moli_css_parse::CssNumericContext {
        font_size_px: Some(f64::from(
            definition_style
                .effective_zoom
                .unzoom(definition_style.clone_font_size().computed_size().px()),
        )),
        ..Default::default()
    };
    let length = |property, basis, default| match element.base_value(property)? {
        SvgAttributeState::Missing => Some(default),
        SvgAttributeState::Valid(SvgValue::Length(length)) => {
            resolve_svg_length(length.value, length.unit, basis, numeric)
        }
        _ => None,
    };
    let width = length(
        SvgPropertyId::MarkerWidth,
        viewport.percentage_basis("width"),
        3.0,
    )?;
    let height = length(
        SvgPropertyId::MarkerHeight,
        viewport.percentage_basis("height"),
        3.0,
    )?;
    if ![width, height, scale]
        .into_iter()
        .all(|value| value.is_finite() && value > 0.0)
    {
        return None;
    }
    let (space, mapping) = crate::context_bootstrap::svg_runtime::svg_viewport_mapping(
        element,
        SvgViewport::new(width, height),
    )?;
    let reference = |property: SvgPropertyId, axis: &str| {
        let basis = space.percentage_basis(axis);
        match tag
            .attribute_ns("", property.name().local_name)
            .map(str::trim)
        {
            Some("left" | "top") => Some(0.0),
            Some("center") => Some(basis * 0.5),
            Some("right" | "bottom") => Some(basis),
            _ => length(property, basis, 0.0),
        }
    };
    let reference = mapping.map_point(LayoutPoint::new(
        reference(SvgPropertyId::RefX, "x")? as f32,
        reference(SvgPropertyId::RefY, "y")? as f32,
    ));
    let orientation = match tag.attribute_ns("", "orient").map(str::trim) {
        Some("auto") => MarkerOrient::Auto {
            reverse_start: false,
        },
        Some("auto-start-reverse") => MarkerOrient::Auto {
            reverse_start: true,
        },
        Some(value) => MarkerOrient::Angle(orient_angle(value)?),
        None => MarkerOrient::Angle(0.0),
    };
    let author_overflow = tag.attribute_ns("", "overflow").is_some()
        || [LonghandId::OverflowX, LonghandId::OverflowY]
            .into_iter()
            .any(|property| {
                runtime.computed_style_overrides_presentation_attribute(&definition_style, property)
            });
    let clip = clips_svg_overflow(&definition_style) || !author_overflow;
    Some(MarkerLayout {
        size: LayoutSize::new(width as f32, height as f32),
        viewport: space,
        mapping,
        clip,
        reference,
        orientation,
        scale,
    })
}

fn orient_angle(value: &str) -> Option<f64> {
    let mut css = cssparser::Parser::new(value);
    let angle = match css.next().ok()? {
        cssparser::Token::Number { value, .. } => f64::from(*value).to_radians(),
        cssparser::Token::Dimension { value, unit, .. } => {
            let value = f64::from(*value);
            if unit.eq_ignore_ascii_case("deg") {
                value.to_radians()
            } else if unit.eq_ignore_ascii_case("grad") {
                value * std::f64::consts::PI / 200.0
            } else if unit.eq_ignore_ascii_case("rad") {
                value
            } else if unit.eq_ignore_ascii_case("turn") {
                value * std::f64::consts::TAU
            } else {
                return None;
            }
        }
        _ => return None,
    };
    (css.is_exhausted() && angle.is_finite()).then_some(angle)
}
