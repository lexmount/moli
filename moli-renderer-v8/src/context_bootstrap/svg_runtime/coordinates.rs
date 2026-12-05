use std::cell::RefCell;

use moli_layout::{
    LayoutPoint, LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutRect, LayoutTransform2D,
    svg::SvgViewport,
};
use moli_svg::{SvgAttributeState, SvgElementKind, SvgPropertyId, SvgValue};
use moli_svg_layout::{SvgLayoutSource, svg_viewport_mapping};

use crate::{
    document_runtime::DomHandle,
    dom::native::SvgElementRef,
    layout_renderer::PageSvgLayoutSource,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

fn svg_nested_viewport(
    reads: &PageSvgLayoutSource<'_, '_>,
    element: SvgElementRef<'_>,
    parent: SvgViewport,
) -> Option<(SvgViewport, LayoutTransform2D, LayoutRect)> {
    moli_svg_layout::svg_nested_viewport(element, parent, |unit| {
        reads.length_context(element.handle(), unit)
    })
}

pub(super) fn used_svg_viewport(
    runtime: &PageScriptHost,
    reads: &PageSvgLayoutSource<'_, '_>,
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
        viewport = svg_nested_viewport(reads, element, viewport)?.0;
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
    let reads = RefCell::new(StyleObservation::new(runtime));
    let source = PageSvgLayoutSource::new(runtime, &reads);
    graphics_transform_in_space(runtime, &source, handle, space)
}

pub(super) fn graphics_transform_to_root_viewport(
    runtime: &PageScriptHost,
    source: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
) -> Option<LayoutTransform2D> {
    graphics_transform_in_space(runtime, source, handle, SvgTransformSpace::RootViewport)
}

fn graphics_transform_in_space(
    runtime: &PageScriptHost,
    source: &PageSvgLayoutSource<'_, '_>,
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
        let style = source.svg_computed_values(node)?;
        if style.clone_display().is_none() {
            return None;
        }
        let (child_viewport, mapping) = if element.descriptor().kind == SvgElementKind::Svg {
            let (child_viewport, mapping, _) = svg_nested_viewport(source, element, viewport)?;
            if space == SvgTransformSpace::NearestViewport && node != handle {
                transform = LayoutTransform2D::IDENTITY;
            }
            (child_viewport, mapping)
        } else {
            (viewport, LayoutTransform2D::IDENTITY)
        };
        let local =
            super::geometry::local_transform(source, node, &style, viewport, child_viewport)?;
        transform = transform.concatenate(local).concatenate(mapping);
        viewport = child_viewport;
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
