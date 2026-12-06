use std::sync::Arc;

use crate::{
    LayoutRect, LayoutTransform2D,
    svg::{
        SvgShapeGeometry, SvgUsedLength, SvgViewport, resolve_absolute_svg_length,
        resolve_svg_geometry_length, resolve_svg_length,
    },
};
use moli_svg::{
    SvgAttributeState, SvgCapabilities, SvgElementKind, SvgGeometryElement, SvgLengthUnit,
    SvgPropertyId, SvgValue,
};
use style::properties::ComputedValues;

use super::{SvgElement, SvgLayoutSource};

pub fn svg_viewport_mapping<S: SvgLayoutSource>(
    source: &S,
    node: S::NodeId,
    viewport: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D)> {
    let Some(SvgAttributeState::Valid(SvgValue::ViewBox(view_box))) =
        source.property(node, SvgPropertyId::ViewBox)
    else {
        return Some((viewport, LayoutTransform2D::IDENTITY));
    };
    let aspect_ratio = match source.property(node, SvgPropertyId::PreserveAspectRatio) {
        Some(SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value))) => value,
        _ => Default::default(),
    };
    Some((
        SvgViewport::from_view_box(view_box)?,
        viewport.view_box_transform(view_box, aspect_ratio)?,
    ))
}

pub fn svg_nested_viewport<S: SvgLayoutSource>(
    source: &S,
    node: S::NodeId,
    parent: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D, LayoutRect)> {
    // Nested SVG establishes its viewport from the SVG lengths. CSS box
    // sizing applies to the outermost SVG and can differ from these values.
    let length = |property: SvgPropertyId, fallback| {
        let Some(SvgAttributeState::Valid(SvgValue::Length(length))) =
            source.property(node, property)
        else {
            return fallback;
        };
        resolve_absolute_svg_length(length.value, length.unit)
            .or_else(|| {
                let context = if length.unit == SvgLengthUnit::Percentage {
                    Default::default()
                } else {
                    source.length_context(node, length.unit)
                };
                resolve_svg_length(
                    length.value,
                    length.unit,
                    parent.percentage_basis(property.name().local_name),
                    context,
                )
            })
            .unwrap_or(fallback)
    };
    let x = length(SvgPropertyId::X, 0.0);
    let y = length(SvgPropertyId::Y, 0.0);
    let width = length(SvgPropertyId::Width, parent.width);
    let height = length(SvgPropertyId::Height, parent.height);
    if width <= 0.0 || height <= 0.0 || ![x, y, width, height].into_iter().all(f64::is_finite) {
        return None;
    }
    let (viewport, view_box) = svg_viewport_mapping(source, node, SvgViewport::new(width, height))?;
    let offset = LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
    let clip = LayoutRect::new(x as f32, y as f32, width as f32, height as f32);
    Some((viewport, offset.concatenate(view_box), clip))
}

pub struct SvgUsePlacement {
    pub viewport: SvgViewport,
    pub translation: LayoutTransform2D,
    pub view_box: LayoutTransform2D,
    pub clip: Option<LayoutRect>,
}

pub fn svg_use_placement<S: SvgLayoutSource>(
    source: &S,
    target: S::NodeId,
    style: &ComputedValues,
    parent: SvgViewport,
) -> Option<SvgUsePlacement> {
    let length = |property, fallback| match resolve_svg_geometry_length(style, parent, property) {
        Some(SvgUsedLength::Length(value)) => value,
        _ => fallback,
    };
    let x = length(SvgPropertyId::X, 0.0);
    let y = length(SvgPropertyId::Y, 0.0);
    let translation = LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
    if !matches!(
        source.descriptor(target)?.kind,
        SvgElementKind::Svg | SvgElementKind::Symbol
    ) {
        return translation.is_finite().then_some(SvgUsePlacement {
            viewport: parent,
            translation,
            view_box: LayoutTransform2D::IDENTITY,
            clip: None,
        });
    }
    let width = length(SvgPropertyId::Width, parent.width);
    let height = length(SvgPropertyId::Height, parent.height);
    if width <= 0.0 || height <= 0.0 || ![x, y, width, height].into_iter().all(f64::is_finite) {
        return None;
    }
    let (viewport, view_box) =
        svg_viewport_mapping(source, target, SvgViewport::new(width, height))?;
    Some(SvgUsePlacement {
        viewport,
        translation,
        view_box,
        clip: Some(LayoutRect::new(0.0, 0.0, width as f32, height as f32)),
    })
}

/// Reuse local geometry independently of the shape's paint and transform.
/// CSS d can animate, while points comes only from the DOM attribute. For
/// length-based shapes compare used lengths after resolving the viewport.
pub(super) fn shape_geometry<S: SvgLayoutSource>(
    source: &S,
    element: &SvgElement<'_, S>,
    computed: &ComputedValues,
    viewport: SvgViewport,
    previous: Option<&Arc<SvgShapeGeometry>>,
    styles_only: bool,
) -> Option<Arc<SvgShapeGeometry>> {
    let kind = element.descriptor().kind;
    if kind == SvgElementKind::Path {
        let d = computed.clone_d();
        if let Some(previous) = previous
            && previous.d.as_ref() == Some(&d)
        {
            return Some(previous.clone());
        }
        let path = SvgGeometryElement::Path {
            path: svg_computed_path(&d),
        };
        return Some(SvgShapeGeometry::new(path, Some(d)));
    }
    if styles_only
        && matches!(kind, SvgElementKind::Polygon | SvgElementKind::Polyline)
        && let Some(previous) = previous
    {
        return Some(previous.clone());
    }
    let used = svg_geometry_for_viewport(source, element.handle(), Some(computed), viewport)?;
    if matches!(&used, SvgGeometryElement::Polyline { points, .. } if points.is_empty())
        && element
            .raw_attribute(SvgPropertyId::Points)
            .is_some_and(|value| !value.trim().is_empty())
    {
        return None;
    }
    if let Some(previous) = previous
        && previous.element == used
    {
        return Some(previous.clone());
    }
    Some(SvgShapeGeometry::new(used, None))
}

pub fn svg_geometry_for_viewport<S: SvgLayoutSource>(
    source: &S,
    node: S::NodeId,
    style: Option<&ComputedValues>,
    viewport: SvgViewport,
) -> Option<SvgGeometryElement> {
    let element = SvgElement::new(source, node)?;
    let kind = element.descriptor().kind;
    if !element
        .descriptor()
        .capabilities
        .contains(SvgCapabilities::GEOMETRY)
    {
        return None;
    }
    let optional_length = |property: SvgPropertyId| {
        let length = if let Some(length) = source.sampled_geometry_length(node, property) {
            length
        } else {
            if let Some(value) =
                style.and_then(|style| resolve_svg_geometry_length(style, viewport, property))
            {
                return match value {
                    SvgUsedLength::Length(value) => Some(value),
                    SvgUsedLength::Auto => None,
                };
            }
            let SvgAttributeState::Valid(SvgValue::Length(length)) =
                element.base_value(property)?
            else {
                return None;
            };
            length
        };
        if !length.value.is_finite() {
            return None;
        }
        resolve_absolute_svg_length(length.value, length.unit).or_else(|| {
            let context = if length.unit == SvgLengthUnit::Percentage {
                Default::default()
            } else {
                source.length_context(node, length.unit)
            };
            resolve_svg_length(
                length.value,
                length.unit,
                viewport.percentage_basis(property.name().local_name),
                context,
            )
        })
    };
    let length = |property| optional_length(property).unwrap_or(0.0);
    let radius = |property, fallback| {
        optional_length(property)
            .or_else(|| optional_length(fallback))
            .unwrap_or(0.0)
    };
    match kind {
        SvgElementKind::Circle => Some(SvgGeometryElement::Circle {
            cx: length(SvgPropertyId::Cx),
            cy: length(SvgPropertyId::Cy),
            r: length(SvgPropertyId::R),
        }),
        SvgElementKind::Ellipse => Some(SvgGeometryElement::Ellipse {
            cx: length(SvgPropertyId::Cx),
            cy: length(SvgPropertyId::Cy),
            rx: length(SvgPropertyId::Rx),
            ry: length(SvgPropertyId::Ry),
        }),
        SvgElementKind::Line => Some(SvgGeometryElement::Line {
            x1: length(SvgPropertyId::X1),
            y1: length(SvgPropertyId::Y1),
            x2: length(SvgPropertyId::X2),
            y2: length(SvgPropertyId::Y2),
        }),
        SvgElementKind::Path => Some(SvgGeometryElement::Path {
            path: match style {
                Some(computed) => svg_computed_path(&computed.clone_d()),
                None => element
                    .raw_attribute(SvgPropertyId::D)
                    .map(moli_svg::parse_path_data)
                    .unwrap_or_default(),
            },
        }),
        SvgElementKind::Polygon | SvgElementKind::Polyline => {
            Some(SvgGeometryElement::from_poly_points(
                element
                    .raw_attribute(SvgPropertyId::Points)
                    .unwrap_or_default(),
                kind == SvgElementKind::Polygon,
            ))
        }
        SvgElementKind::Rect => Some(SvgGeometryElement::Rect {
            x: length(SvgPropertyId::X),
            y: length(SvgPropertyId::Y),
            width: length(SvgPropertyId::Width),
            height: length(SvgPropertyId::Height),
            rx: radius(SvgPropertyId::Rx, SvgPropertyId::Ry),
            ry: radius(SvgPropertyId::Ry, SvgPropertyId::Rx),
        }),
        _ => None,
    }
}

fn svg_computed_path(d: &style::values::computed::DProperty) -> moli_svg::SvgPath {
    match d {
        style::values::computed::DProperty::Path(path) => super::path::geometry_path(path),
        style::values::computed::DProperty::None => Default::default(),
    }
}

/// Both clipPathUnits and maskContentUnits default to userSpaceOnUse.
/// Resolve lengths in the local viewport and place that content at each use.
pub(super) fn resource_space(
    units: Option<&str>,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<(SvgViewport, LayoutTransform2D)> {
    match units {
        None | Some("userSpaceOnUse") => Some((viewport, LayoutTransform2D::IDENTITY)),
        Some("objectBoundingBox") => Some((
            SvgViewport::new(1.0, 1.0),
            LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]),
        )),
        _ => None,
    }
}
