use std::cell::RefCell;

use moli_layout::{
    LayoutTransform2D,
    svg::{
        SvgViewport,
        solver::{SvgBoundsKind, SvgQueryPath, SvgQueryViewport, SvgTransformSpace},
    },
};

use crate::{
    document_runtime::DomHandle,
    layout_renderer::PageSvgLayoutSource,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

fn query_path(
    source: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
) -> Option<SvgQueryPath<DomHandle>> {
    let dom = source.dom_host();
    SvgQueryPath::new(source, handle, |node| {
        let parent = dom.parent_node(node)?;
        Some(dom.shadow_root_host(parent).unwrap_or(parent))
    })
}

pub(super) fn viewport(
    runtime: &PageScriptHost,
    source: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    usage: SvgQueryViewport,
) -> SvgViewport {
    let environment = runtime.style_viewport();
    let fallback = SvgViewport::new(
        environment.width.unwrap_or(100.0),
        environment.height.unwrap_or(100.0),
    );
    query_path(source, handle)
        .and_then(|path| {
            path.viewport(
                source,
                usage,
                || layout_root_viewport(runtime, path.root()).map(|pair| pair.0),
                fallback,
            )
        })
        .unwrap_or(fallback)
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
    let path = query_path(source, handle)?;
    let retained = runtime.retained_svg_dom_metrics(handle, true).is_some();
    let (viewport, placement) = layout_root_viewport(runtime, path.root())?;
    if retained
        && let Some(document) = dom.owner_document_handle(handle)
        && let Some(Some(transform)) =
            runtime.with_latest_layout_tree_for_document(document, |tree| {
                path.compose_transform(space, placement, |node, _| {
                    tree.svg_dom_metrics(node)?.local_transform
                })
            })
    {
        return Some(transform);
    }
    path.live_transform(
        source,
        space,
        viewport,
        placement,
        |node, style, viewport| {
            source.element_bounds(node, style, viewport, SvgBoundsKind::TransformReference)
        },
    )
}

fn layout_root_viewport(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> Option<(SvgViewport, LayoutTransform2D)> {
    let dom = runtime.dom_host();
    if !runtime.layout_policy().uses_real_layout() || !dom.is_connected(root) {
        return None;
    }
    let document = dom.owner_document_handle(root)?;
    let (size, transform) = if runtime.layout_policy().is_realtime() {
        runtime.ensure_observable_document_layout(document).ok()?;
        let read = || {
            runtime
                .with_latest_layout_tree_for_document(document, |tree| {
                    tree.svg_viewport_coordinates(root)
                })
                .flatten()
        };
        if let Some(viewport) = read() {
            viewport
        } else {
            runtime
                .prepare_svg_query_geometry(document, &[], Some(root))
                .ok()?;
            read()?
        }
    } else {
        runtime.lazy_svg_viewport_coordinates(document, root)?
    };
    Some((
        SvgViewport::new(f64::from(size.width), f64::from(size.height)),
        transform,
    ))
}
