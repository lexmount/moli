use moli_css_parse::CssNumericContext;
use moli_dom::native::{DomHost, NativeNodeId, SvgElementRef};
use moli_layout::{
    LayoutRect, LayoutTransform2D,
    svg::{
        SvgUsedLength, SvgViewport, resolve_absolute_svg_length, resolve_svg_geometry_length,
        resolve_svg_length,
    },
};
use moli_svg::{
    SvgAttributeState, SvgElementKind, SvgGeometryElement, SvgLengthUnit, SvgPropertyId, SvgValue,
};
use style::properties::ComputedValues;

pub fn svg_viewport_mapping(
    element: SvgElementRef<'_>,
    viewport: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D)> {
    let Some(SvgAttributeState::Valid(SvgValue::ViewBox(view_box))) =
        element.base_value(SvgPropertyId::ViewBox)
    else {
        return Some((viewport, LayoutTransform2D::IDENTITY));
    };
    let aspect_ratio = match element.base_value(SvgPropertyId::PreserveAspectRatio) {
        Some(SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value))) => value,
        _ => Default::default(),
    };
    Some((
        SvgViewport::from_view_box(view_box)?,
        viewport.view_box_transform(view_box, aspect_ratio)?,
    ))
}

pub fn svg_nested_viewport(
    element: SvgElementRef<'_>,
    parent: SvgViewport,
    length_context: impl Fn(SvgLengthUnit) -> CssNumericContext,
) -> Option<(SvgViewport, LayoutTransform2D, LayoutRect)> {
    // Nested SVG establishes its viewport from the SVG lengths. CSS box
    // sizing applies to the outermost SVG and can differ from these values.
    let length = |property: SvgPropertyId, fallback| {
        let Some(SvgAttributeState::Valid(SvgValue::Length(length))) = element.base_value(property)
        else {
            return fallback;
        };
        resolve_absolute_svg_length(length.value, length.unit)
            .or_else(|| {
                let context = if length.unit == SvgLengthUnit::Percentage {
                    Default::default()
                } else {
                    length_context(length.unit)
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
    let (viewport, view_box) = svg_viewport_mapping(element, SvgViewport::new(width, height))?;
    let offset = LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
    let clip = LayoutRect::new(x as f32, y as f32, width as f32, height as f32);
    Some((viewport, offset.concatenate(view_box), clip))
}

pub fn svg_use_viewport(
    style: &ComputedValues,
    target: SvgElementRef<'_>,
    parent: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D, Option<LayoutRect>)> {
    let placement = svg_use_placement(style, target, parent)?;
    Some((
        placement.viewport,
        placement.translation.concatenate(placement.view_box),
        placement
            .clip
            .map(|rect| placement.translation.map_rect(rect).bounding_rect()),
    ))
}

pub(crate) struct SvgUsePlacement {
    pub viewport: SvgViewport,
    pub translation: LayoutTransform2D,
    pub view_box: LayoutTransform2D,
    pub clip: Option<LayoutRect>,
}

pub(crate) fn svg_use_placement(
    style: &ComputedValues,
    target: SvgElementRef<'_>,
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
        target.descriptor().kind,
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
    let (viewport, view_box) = svg_viewport_mapping(target, SvgViewport::new(width, height))?;
    Some(SvgUsePlacement {
        viewport,
        translation,
        view_box,
        clip: Some(LayoutRect::new(0.0, 0.0, width as f32, height as f32)),
    })
}

pub fn svg_use_instance_for_native_layout(
    dom: &DomHost,
    element: NativeNodeId,
) -> Option<(NativeNodeId, NativeNodeId)> {
    let (root, _) = dom.svg_use_instance(element)?;
    Some((root, dom.first_child(root)?))
}

pub fn svg_geometry_for_viewport(
    element: SvgElementRef<'_>,
    style: Option<&ComputedValues>,
    viewport: SvgViewport,
    length_context: impl Fn(SvgLengthUnit) -> CssNumericContext,
) -> Option<SvgGeometryElement> {
    let geometry = element.as_geometry()?;
    let optional_length = |property: SvgPropertyId| {
        if let Some(value) =
            style.and_then(|style| resolve_svg_geometry_length(style, viewport, property))
        {
            return match value {
                SvgUsedLength::Length(value) => Some(value),
                SvgUsedLength::Auto => None,
            };
        }
        let length = geometry.length(property)?;
        resolve_absolute_svg_length(length.value, length.unit).or_else(|| {
            let context = if length.unit == SvgLengthUnit::Percentage {
                Default::default()
            } else {
                length_context(length.unit)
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
    match geometry.element().descriptor().kind {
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
                Some(computed) => svg_computed_path(computed),
                None => geometry
                    .element()
                    .raw_attribute(SvgPropertyId::D)
                    .map(moli_svg::parse_path_data)
                    .unwrap_or_default(),
            },
        }),
        SvgElementKind::Polygon | SvgElementKind::Polyline => {
            Some(SvgGeometryElement::from_poly_points(
                geometry
                    .element()
                    .raw_attribute(SvgPropertyId::Points)
                    .unwrap_or_default(),
                geometry.element().descriptor().kind == SvgElementKind::Polygon,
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

fn svg_computed_path(computed: &style::properties::ComputedValues) -> moli_svg::SvgPath {
    match computed.clone_d() {
        style::values::computed::DProperty::Path(path) => crate::path::geometry_path(&path),
        style::values::computed::DProperty::None => Default::default(),
    }
}
