use std::{cell::RefCell, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutFlushReason, LayoutPassRequest, LayoutQuad, LayoutSize,
    LayoutSource, LayoutViewport, NoEmbeddedFrames, PaintCaptureRequest, PaintColor,
    svg::solver::SvgForeignObjectLayout,
};

use crate::{document_runtime::DomHandle, native_bridge::element::StyleObservation};

use super::{
    finish_layout_with_svg_sources, inline_svg::project_geometry,
    source_view::NativeLayoutSourceView, style_resolver::with_layout_style_observation,
};

const MAX_FOREIGN_OBJECT_GEOMETRY_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn layout_svg_foreign_object(
    reads: &RefCell<StyleObservation<'_>>,
    root: DomHandle,
    size: LayoutSize,
    clips_overflow: bool,
    services: &mut DocumentLayoutServices,
) -> Option<SvgForeignObjectLayout<DomHandle>> {
    let runtime = reads.borrow().runtime();
    let dom = runtime.dom_host();
    if dom.svg_use_resource_source_for_node(root).is_some() {
        return None;
    }
    const MAX_EMBEDDED_SVG_LAYOUTS: usize = 16;
    let ancestors = std::iter::successors(Some(root), |&node| {
        let parent = dom.parent_node(node)?;
        Some(dom.shadow_root_host(parent).unwrap_or(parent))
    });
    let too_deep = ancestors
        .filter(|&node| {
            dom.element(node)
                .is_some_and(|tag| tag.is_svg_element("foreignObject"))
        })
        .nth(MAX_EMBEDDED_SVG_LAYOUTS)
        .is_some();
    if too_deep {
        return None;
    }
    let document = dom.owner_document_handle(root)?;
    let css_images = runtime.css_image_paint_snapshot();
    let source = NativeLayoutSourceView::with_paint_resources(
        runtime,
        root,
        reads.borrow().for_layout_subtree(),
        true,
        Some(&css_images),
    );
    let mut descendants = Vec::new();
    let mut pending = source.flat_children(root).collect::<Vec<_>>();
    while let Some(node) = pending.pop() {
        if dom.element(node).is_some() {
            descendants.push(node);
            if descendants.len()
                > MAX_FOREIGN_OBJECT_GEOMETRY_BYTES / size_of::<(DomHandle, LayoutQuad)>()
            {
                return None;
            }
        }
        pending.extend(source.flat_children(node));
    }
    let viewport = LayoutViewport::new(
        size.width.ceil().max(1.0) as u32,
        size.height.ceil().max(1.0) as u32,
        1.0,
    );
    let capture = PaintCaptureRequest {
        base_background_color: PaintColor::TRANSPARENT,
        include_viewport_controls: false,
        ..if clips_overflow {
            PaintCaptureRequest::viewport()
        } else {
            PaintCaptureRequest::full_document()
        }
    };
    let request = LayoutPassRequest::with_capture(viewport, LayoutFlushReason::Screenshot, capture);
    let prepared =
        with_layout_style_observation(&mut reads.borrow_mut(), document, None, |resolver| {
            resolver.set_svg_embedded_root(root, size);
            moli_layout::prepare_layout_pass(&source, resolver, request)
        })
        .ok()?;
    let measured = moli_layout::measure_prepared_layout_pass(prepared, services).ok()?;
    let mut pass = finish_layout_with_svg_sources(
        measured,
        &source,
        services,
        &mut NoEmbeddedFrames,
        true,
        true,
    )
    .ok()?;
    pass.tree
        .publish_frozen_svg_geometry(project_geometry)
        .ok()?;
    pass.tree.validate_retention_budget().ok()?;
    Some(SvgForeignObjectLayout {
        snapshot: Arc::new(pass.take_paint_snapshot().ok()?),
        tree: Box::new(pass.into_tree()),
        descendants,
    })
}
