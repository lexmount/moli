use std::{cell::RefCell, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutFlushReason, LayoutPassRequest, LayoutQuad, LayoutQuery,
    LayoutQueryAnswer, LayoutQueryBatch, LayoutRect, LayoutSize, LayoutSource, LayoutTransform2D,
    LayoutViewport, PaintCaptureRequest, PaintColor,
    svg::{SvgEmbeddedContent, SvgSceneNode, SvgViewport, svg_positioning_rect},
};
use style::properties::ComputedValues;

use crate::{document_runtime::DomHandle, native_bridge::element::StyleObservation};

use super::{
    inline_svg::clips_svg_overflow, source_view::NativeLayoutSourceView,
    style_resolver::with_layout_style_observation,
};

pub(super) fn layout_svg_foreign_object(
    reads: &RefCell<StyleObservation<'_>>,
    root: DomHandle,
    computed: &ComputedValues,
    svg_viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
    element_index: usize,
    elements: &mut Vec<DomHandle>,
) -> Option<SvgSceneNode> {
    let runtime = reads.borrow().runtime();
    let dom = runtime.dom_host();
    if dom.svg_use_resource_source_for_node(root).is_some() {
        return None;
    }
    let document = dom.owner_document_handle(root)?;
    let region = svg_positioning_rect(computed, svg_viewport)?;
    let local_transform = moli_layout::svg::resolve_svg_transform(computed, svg_viewport, || {
        Some(moli_svg::SvgGeometryBox {
            x: region.x.into(),
            y: region.y.into(),
            width: region.width.into(),
            height: region.height.into(),
        })
    })?;
    let zoom = computed.effective_zoom.value();
    let size = LayoutSize::new(region.width * zoom, region.height * zoom);
    let bounds = LayoutRect::new(0.0, 0.0, size.width, size.height);
    let unzoom = 1.0 / f64::from(zoom);
    let placement = LayoutTransform2D::new([
        unzoom,
        0.0,
        0.0,
        unzoom,
        f64::from(region.x),
        f64::from(region.y),
    ]);
    let transform = local_transform.concatenate(placement);
    let clipping = clips_svg_overflow(computed);
    if size.width <= 0.0 || size.height <= 0.0 {
        return Some(SvgSceneNode::Container {
            element_index,
            transform,
            clip: None,
            opacity: 1.0,
            children: Vec::new(),
        });
    }
    if !transform.is_finite() || !size.width.is_finite() || !size.height.is_finite() {
        return None;
    }

    let css_images = runtime.css_image_paint_snapshot();
    let source = NativeLayoutSourceView::with_paint_resources(
        runtime,
        root,
        StyleObservation::new(runtime),
        true,
        Some(&css_images),
    );
    let mut descendants = Vec::new();
    let mut pending = source.flat_children(root).collect::<Vec<_>>();
    while let Some(node) = pending.pop() {
        if let Some(element) = dom.element(node) {
            if element.is_svg_element("svg") {
                return None;
            }
            descendants.push(node);
            if descendants.len()
                > moli_image::MAX_ENCODED_SVG_BYTES / size_of::<(DomHandle, LayoutQuad)>()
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
        ..if clipping {
            PaintCaptureRequest::viewport()
        } else {
            PaintCaptureRequest::full_document()
        }
    };
    let request = LayoutPassRequest::with_capture(viewport, LayoutFlushReason::Screenshot, capture);
    let mut pass =
        with_layout_style_observation(&mut reads.borrow_mut(), document, None, |resolver| {
            resolver.set_svg_embedded_root(root, size);
            moli_layout::build_layout_pass(&source, resolver, services, request)
        })
        .ok()?;
    let query = descendants
        .iter()
        .copied()
        .map(|source| LayoutQuery::ClientRects { source })
        .collect();
    let result = pass
        .tree
        .answer_queries(&LayoutQueryBatch::new(query), pass.metrics);
    let mut geometry = Vec::new();
    for (node, answer) in descendants.into_iter().zip(result.answers) {
        let LayoutQueryAnswer::ClientRects(quads) = answer else {
            unreachable!("requested client rects")
        };
        if !quads.is_empty() {
            let index = elements.len();
            elements.push(node);
            geometry.extend(quads.into_iter().map(|quad| (index, quad)));
        }
    }
    let content = SvgEmbeddedContent {
        bounds,
        clips_overflow: clipping,
        snapshot: Arc::new(pass.take_paint_snapshot().ok()?),
        geometry,
        opacity: computed.clone_opacity(),
    };
    Some(SvgSceneNode::Embedded {
        element_index,
        transform,
        content: Box::new(content),
    })
}
