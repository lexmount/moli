use moli_layout::{
    LayoutPoint, LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutRect, LayoutTransform2D,
    svg::{
        SvgUsedLength, SvgViewport, resolve_absolute_svg_length, resolve_svg_geometry_length,
        resolve_svg_length, resolve_svg_transform,
    },
};
use moli_svg::{SvgAttributeState, SvgElementKind, SvgLengthUnit, SvgPropertyId, SvgValue};
use style::properties::ComputedValues;

use crate::{
    document_runtime::DomHandle,
    dom::native::SvgElementRef,
    native_bridge::{PageScriptHost, element::ComputedStyleRead},
};

pub(crate) fn svg_viewport_mapping(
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

pub(crate) fn svg_nested_viewport(
    runtime: &PageScriptHost,
    element: SvgElementRef<'_>,
    parent: SvgViewport,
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
                    super::builders::svg_length_numeric_context(
                        runtime,
                        element.handle(),
                        length.unit,
                        true,
                    )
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

pub(crate) fn svg_use_viewport(
    style: &ComputedValues,
    target: SvgElementRef<'_>,
    parent: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D, Option<LayoutRect>)> {
    let length = |property, fallback| match resolve_svg_geometry_length(style, parent, property) {
        Some(SvgUsedLength::Length(value)) => value,
        _ => fallback,
    };
    let x = length(SvgPropertyId::X, 0.0);
    let y = length(SvgPropertyId::Y, 0.0);
    let offset = LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
    if !matches!(
        target.descriptor().kind,
        SvgElementKind::Svg | SvgElementKind::Symbol
    ) {
        return offset.is_finite().then_some((parent, offset, None));
    }
    let width = length(SvgPropertyId::Width, parent.width);
    let height = length(SvgPropertyId::Height, parent.height);
    if width <= 0.0 || height <= 0.0 || ![x, y, width, height].into_iter().all(f64::is_finite) {
        return None;
    }
    let (viewport, mapping) = svg_viewport_mapping(target, SvgViewport::new(width, height))?;
    let clip = LayoutRect::new(x as f32, y as f32, width as f32, height as f32);
    Some((viewport, offset.concatenate(mapping), Some(clip)))
}

pub(crate) fn svg_use_instance_for_native_layout(
    runtime: &PageScriptHost,
    element: DomHandle,
) -> Option<(DomHandle, DomHandle)> {
    let dom = runtime.dom_host();
    let (root, _) = dom.svg_use_instance(element)?;
    Some((root, dom.first_child(root)?))
}

pub(super) fn used_svg_viewport(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SvgViewport> {
    let dom = runtime.dom_host();
    let mut ancestors = Vec::new();
    let mut current = Some(handle);
    let mut view_box = None;
    while let Some(node) = current {
        let element = dom.svg_element(node)?;
        if element.descriptor().kind == SvgElementKind::Svg {
            if let Some(SvgAttributeState::Valid(SvgValue::ViewBox(value))) =
                element.base_value(SvgPropertyId::ViewBox)
            {
                view_box = SvgViewport::from_view_box(value);
                break;
            }
            ancestors.push(node);
        }
        current = dom
            .node(node)?
            .parent_node_id()
            .map(|parent| dom.shadow_root_host(parent).unwrap_or(parent));
        if current.is_some_and(|parent| dom.svg_element(parent).is_none()) {
            break;
        }
    }
    let mut viewport = if let Some(viewport) = view_box {
        viewport
    } else {
        layout_root_viewport(runtime, ancestors.pop()?)?.0
    };
    for node in ancestors.into_iter().rev() {
        let element = dom.svg_element(node)?;
        viewport = svg_nested_viewport(runtime, element, viewport)?.0;
    }
    Some(viewport)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SvgTransformSpace {
    NearestViewport,
    RootViewport,
    Screen,
}

pub(super) fn graphics_transform(
    runtime: &PageScriptHost,
    handle: DomHandle,
    screen: bool,
) -> Option<LayoutTransform2D> {
    let space = if screen {
        SvgTransformSpace::Screen
    } else {
        SvgTransformSpace::NearestViewport
    };
    graphics_transform_in_space(runtime, handle, space)
}

pub(super) fn graphics_transform_to_root_viewport(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<LayoutTransform2D> {
    graphics_transform_in_space(runtime, handle, SvgTransformSpace::RootViewport)
}

fn graphics_transform_in_space(
    runtime: &PageScriptHost,
    handle: DomHandle,
    space: SvgTransformSpace,
) -> Option<LayoutTransform2D> {
    let dom = runtime.dom_host();
    if !dom.is_connected(handle) {
        return None;
    }
    let mut ancestors = vec![handle];
    let mut current = handle;
    while let Some(parent) = dom.node(current)?.parent_node_id() {
        let parent = dom.shadow_root_host(parent).unwrap_or(parent);
        if dom.svg_element(parent).is_none() {
            break;
        }
        ancestors.push(parent);
        current = parent;
    }
    let root = ancestors.pop()?;
    let root_element = dom.svg_element(root)?;
    if root_element.descriptor().kind != SvgElementKind::Svg {
        return None;
    }
    let (viewport, screen_transform) = layout_root_viewport(runtime, root)?;
    let (mut viewport, outer) = svg_viewport_mapping(root_element, viewport)?;
    let mut transform = if space == SvgTransformSpace::Screen {
        screen_transform.concatenate(outer)
    } else {
        outer
    };
    for node in ancestors.into_iter().rev() {
        let element = dom.svg_element(node)?;
        let style = ComputedStyleRead::new(runtime, node).computed_values()?;
        if style.clone_display().is_none() {
            return None;
        }
        let local = resolve_svg_transform(&style, viewport, || {
            if matches!(
                element.descriptor().kind,
                SvgElementKind::Image | SvgElementKind::ForeignObject
            ) {
                let rect = if element.descriptor().kind == SvgElementKind::Image {
                    let (width, height) = runtime
                        .image_resource_intrinsic_size(node)
                        .unwrap_or_default();
                    crate::layout_renderer::svg_image_positioning_rect(
                        &style, viewport, width, height,
                    )?
                } else {
                    moli_layout::svg::svg_positioning_rect(&style, viewport)?
                };
                return Some(moli_svg::SvgGeometryBox {
                    x: f64::from(rect.x),
                    y: f64::from(rect.y),
                    width: f64::from(rect.width),
                    height: f64::from(rect.height),
                });
            }
            let geometry = super::svg_geometry_for_viewport(runtime, node, Some(&style), viewport)?;
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        if element.descriptor().kind == SvgElementKind::Svg {
            let (child_viewport, mapping, _) = svg_nested_viewport(runtime, element, viewport)?;
            if space == SvgTransformSpace::NearestViewport && node != handle {
                transform = LayoutTransform2D::IDENTITY;
            }
            transform = transform.concatenate(local).concatenate(mapping);
            viewport = child_viewport;
        } else {
            transform = transform.concatenate(local);
        }
    }
    transform.is_finite().then_some(transform)
}

fn layout_root_viewport(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Option<(SvgViewport, LayoutTransform2D)> {
    let document = runtime.dom_host().owner_document_handle(source)?;
    let result = crate::native_bridge::element::observable_geometry_batch(
        runtime,
        document,
        &LayoutQueryBatch::new(vec![
            LayoutQuery::BoxModel { source },
            LayoutQuery::ResizeObserverMetrics { source },
        ]),
    )
    .ok()?;
    let [
        LayoutQueryAnswer::BoxModel(Some(model)),
        LayoutQueryAnswer::ResizeObserverMetrics(Some(metrics)),
    ] = result.answers.as_slice()
    else {
        return None;
    };
    let width = f64::from(metrics.content_rect.width);
    let height = f64::from(metrics.content_rect.height);
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let [origin, horizontal, _, vertical] = model.content.points;
    let axis = |end: LayoutPoint, size| {
        (
            (f64::from(end.x) - f64::from(origin.x)) / size,
            (f64::from(end.y) - f64::from(origin.y)) / size,
        )
    };
    let (a, b) = axis(horizontal, width);
    let (c, d) = axis(vertical, height);
    Some((
        SvgViewport::new(width, height),
        LayoutTransform2D::new([a, b, c, d, origin.x.into(), origin.y.into()]),
    ))
}
