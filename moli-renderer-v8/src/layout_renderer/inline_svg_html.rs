use std::{cell::RefCell, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutFlushReason, LayoutPassRequest, LayoutQuad, LayoutSize,
    LayoutSource, LayoutViewport, NoEmbeddedFrames, PaintCaptureRequest, PaintColor,
    SvgEmbeddedLayoutPass, svg::solver::SvgForeignObjectLayout,
};

use crate::{document_runtime::DomHandle, native_bridge::element::StyleObservation};

use super::{
    finish_layout_with_svg_sources, inline_svg::project_geometry,
    source_view::NativeLayoutSourceView, style_resolver::with_layout_style_observation,
};

const MAX_FOREIGN_OBJECT_GEOMETRY_BYTES: usize = 16 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    static REUSED_CSS_SOURCES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reused_css_sources() -> usize {
    REUSED_CSS_SOURCES.with(std::cell::Cell::get)
}

pub(super) fn layout_svg_foreign_object(
    reads: &RefCell<StyleObservation<'_>>,
    root: DomHandle,
    size: LayoutSize,
    clips_overflow: bool,
    services: &mut DocumentLayoutServices,
    mut embedded: Option<&mut SvgEmbeddedLayoutPass<'_, DomHandle>>,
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
        if dom
            .node(node)
            .is_some_and(|node| node.is_element() || node.is_text())
        {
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
    let mut request =
        LayoutPassRequest::with_capture(viewport, LayoutFlushReason::Screenshot, capture);
    if embedded.is_some() {
        request = request.with_retained_layout_world();
    }
    let retained = embedded
        .as_mut()
        .and_then(|embedded| embedded.take(root, size));
    let changes = embedded.as_ref().and_then(|embedded| embedded.changes());
    let prepared =
        with_layout_style_observation(&mut reads.borrow_mut(), document, None, |resolver| {
            resolver.set_svg_embedded_root(root, size);
            moli_layout::prepare_layout_pass_reusing(&source, resolver, request, retained, changes)
        })
        .ok()?;
    let measured = moli_layout::measure_prepared_layout_pass(prepared, services).ok()?;
    let mut pass = finish_layout_with_svg_sources(
        measured,
        &source,
        services,
        &mut NoEmbeddedFrames,
        moli_layout::InlineSvgDemand::Filter(&|_| true),
        true,
        None,
    )
    .ok()?
    .into_complete()
    .ok()?;
    pass.tree
        .project_published_svg_geometry(project_geometry)
        .ok()?;
    pass.tree.validate_retention_budget().ok()?;
    #[cfg(test)]
    REUSED_CSS_SOURCES.with(|count| count.set(count.get() + pass.metrics.pruned_source_count));
    if let Some(embedded) = embedded
        && let Some(world) = pass.take_retained_layout()
    {
        embedded.retain(root, size, world);
    }
    Some(SvgForeignObjectLayout {
        snapshot: Arc::new(pass.take_paint_snapshot().ok()?),
        tree: Box::new(pass.into_tree()),
        descendants,
    })
}
