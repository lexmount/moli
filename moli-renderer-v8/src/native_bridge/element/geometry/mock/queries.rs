use std::time::Duration;

use moli_layout::{
    LayoutAnswers, LayoutBoxModel, LayoutCaretPosition, LayoutDocumentMetrics,
    LayoutElementMetrics, LayoutFlushReason, LayoutHit, LayoutIntersectionGeometry,
    LayoutPassMetrics, LayoutPoint, LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutRect,
    LayoutResizeObserverMetrics, LayoutResizeObserverSize, LayoutScrollContainerMetrics,
    LayoutScrollIntoViewGeometry, LayoutSize,
};

use super::super::client_rect::{quad_from_client_rect, zero_client_rect};
use super::layout::{
    MockHitTestOptions, compute_mock_client_rect, compute_mock_offset_parent, mock_hit_test_handle,
    mock_layout_client_rect_for_node,
};
use crate::{document_runtime::DomHandle, dom::native::Node, native_bridge::PageScriptHost};

pub(crate) fn answer_queries(
    runtime: &PageScriptHost,
    document: DomHandle,
    reason: LayoutFlushReason,
    batch: &LayoutQueryBatch<DomHandle>,
) -> LayoutAnswers<DomHandle> {
    let answers = batch
        .queries
        .iter()
        .map(|query| answer_query(runtime, document, query))
        .collect();
    LayoutAnswers {
        answers,
        metrics: LayoutPassMetrics {
            reason,
            elapsed: Duration::ZERO,
            box_tree_elapsed: Duration::ZERO,
            list_marker_elapsed: Duration::ZERO,
            form_control_elapsed: Duration::ZERO,
            inline_preparation_elapsed: Duration::ZERO,
            numeric_layout_elapsed: Duration::ZERO,
            numeric_first_pass_elapsed: Duration::ZERO,
            numeric_followup_passes_elapsed: Duration::ZERO,
            overflow_detection_elapsed: Duration::ZERO,

            embedded_frame_elapsed: Duration::ZERO,
            projection_elapsed: Duration::ZERO,
            numeric_layout_pass_count: 1,
            subtree_layout_root_count: 0,
            box_count: 0,
            retained_box_count: 0,
            pruned_source_count: 0,
            retained_embedded_box_count: 0,
            retained_numeric_layout_hits: 0,
            retained_numeric_tree: false,
            reused_inline_contexts: 0,
            reused_overflow_projection: false,
            fragment_count: 0,
            paint_event_count: 0,
            paint_culled_event_count: 0,
            paint_text_line_count: 0,
            paint_culled_text_line_count: 0,
            paint_operation_count: 0,
            fallback_count: 1,
        },
    }
}

pub(crate) fn answer_query(
    runtime: &PageScriptHost,
    document: DomHandle,
    query: &LayoutQuery<DomHandle>,
) -> LayoutQueryAnswer<DomHandle> {
    match query {
        LayoutQuery::DocumentMetrics => {
            let viewport = runtime.layout_viewport_for_document(document);
            let viewport_scroll = runtime
                .dom_host()
                .dom()
                .document_element_handle_for_document(document)
                .and_then(|root| runtime.dom_host().node(root))
                .and_then(Node::as_element)
                .map(|element| {
                    LayoutPoint::new(element.scroll_left() as f32, element.scroll_top() as f32)
                })
                .unwrap_or(LayoutPoint::ZERO);
            LayoutQueryAnswer::DocumentMetrics(LayoutDocumentMetrics {
                viewport,
                viewport_scroll,
                content_size: LayoutSize::new(
                    viewport.css_width as f32,
                    viewport.css_height as f32,
                ),
            })
        }
        LayoutQuery::BoxModel { source } => {
            LayoutQueryAnswer::BoxModel(mock_box_model(runtime, *source))
        }
        LayoutQuery::ClientRects { source } => LayoutQueryAnswer::ClientRects(
            mock_layout_client_rect_for_node(runtime, *source)
                .map(quad_from_client_rect)
                .into_iter()
                .collect(),
        ),
        LayoutQuery::ContentQuads { source } => LayoutQueryAnswer::ContentQuads(
            mock_layout_client_rect_for_node(runtime, *source)
                .map(quad_from_client_rect)
                .into_iter()
                .collect(),
        ),
        LayoutQuery::TextRangeRects { source, .. } => LayoutQueryAnswer::TextRangeRects(
            mock_layout_client_rect_for_node(runtime, *source)
                .map(quad_from_client_rect)
                .into_iter()
                .collect(),
        ),
        LayoutQuery::ElementMetrics { source } => {
            LayoutQueryAnswer::ElementMetrics(mock_element_metrics(runtime, *source))
        }
        LayoutQuery::OffsetSize { source } => LayoutQueryAnswer::OffsetSize(
            mock_element_metrics(runtime, *source).map(|metrics| metrics.offset_size),
        ),
        LayoutQuery::ResizeObserverMetrics { source } => {
            // Keep Mock's existing approximate physical-as-logical contract.
            LayoutQueryAnswer::ResizeObserverMetrics(mock_element_metrics(runtime, *source).map(
                |metrics| {
                    let content = metrics.content_size;
                    let dpr = f64::from(
                        runtime
                            .layout_viewport_for_document(runtime.document_handle())
                            .device_pixel_ratio,
                    );
                    LayoutResizeObserverMetrics {
                        content_rect: LayoutRect::new(0.0, 0.0, content.width, content.height),
                        content_box_size: LayoutResizeObserverSize {
                            inline_size: content.width,
                            block_size: content.height,
                        },
                        border_box_size: LayoutResizeObserverSize {
                            inline_size: metrics.offset_size.width,
                            block_size: metrics.offset_size.height,
                        },
                        device_pixel_content_box_size: (
                            (f64::from(content.width) * dpr).round(),
                            (f64::from(content.height) * dpr).round(),
                        ),
                    }
                },
            ))
        }
        LayoutQuery::UsedGridTracks { .. } => LayoutQueryAnswer::UsedGridTracks(None),
        LayoutQuery::ScrollIntoViewGeometry { source } => {
            LayoutQueryAnswer::ScrollIntoViewGeometry(mock_scroll_into_view_geometry(
                runtime, document, *source,
            ))
        }
        LayoutQuery::IntersectionGeometry { target, root } => {
            LayoutQueryAnswer::IntersectionGeometry(mock_intersection_geometry(
                runtime, document, *target, *root,
            ))
        }
        // Mock geometry does not have CSS pointer-events data.
        LayoutQuery::HitTest { point, .. } => {
            LayoutQueryAnswer::HitTest(mock_layout_hit(runtime, document, *point))
        }
        LayoutQuery::HitTestAll { point, .. } => LayoutQueryAnswer::HitTestAll(
            mock_layout_hit(runtime, document, *point)
                .into_iter()
                .collect(),
        ),
        LayoutQuery::CaretPosition { point } => LayoutQueryAnswer::CaretPosition(
            mock_hit_test_handle(
                runtime,
                document,
                *point,
                MockHitTestOptions {
                    include_empty_viewport: false,
                    ignore_inert: true,
                    ..MockHitTestOptions::default()
                },
            )
            .map(|source| {
                let model = mock_box_model(runtime, source);
                LayoutCaretPosition {
                    source,
                    utf16_offset: None,
                    at_source_start: false,
                    rect: model
                        .map(|model| model.border)
                        .unwrap_or_else(|| quad_from_client_rect(zero_client_rect())),
                    ancestor_boxes: model.map(|model| vec![(source, model)]).unwrap_or_default(),
                }
            }),
        ),
        LayoutQuery::EventRelativePosition {
            source,
            point,
            page_point,
            ..
        } => {
            let rect = compute_mock_client_rect(runtime, *source);
            LayoutQueryAnswer::EventRelativePosition(moli_layout::EventRelativePosition {
                offset: LayoutPoint::new(point.x - rect.left as f32, point.y - rect.top as f32),
                layer: *page_point,
            })
        }
    }
}

fn mock_layout_hit(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: LayoutPoint,
) -> Option<LayoutHit<DomHandle>> {
    let source = mock_hit_test_handle(runtime, document, point, MockHitTestOptions::default())?;
    Some(LayoutHit {
        source,
        fragment: None,
        paint_order: None,
        local_point: point,
        is_text: false,
    })
}

fn mock_box_model(runtime: &PageScriptHost, source: DomHandle) -> Option<LayoutBoxModel> {
    let rect = mock_layout_client_rect_for_node(runtime, source)?;
    let quad = quad_from_client_rect(rect);
    Some(LayoutBoxModel {
        content: quad,
        padding: quad,
        border: quad,
        margin: quad,
    })
}

fn mock_element_metrics(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Option<LayoutElementMetrics<DomHandle>> {
    let rect = mock_layout_client_rect_for_node(runtime, source)?;
    let size = LayoutSize::new(rect.width as f32, rect.height as f32);
    let offset = runtime
        .dom_host()
        .node(source)
        .and_then(Node::as_element)
        .map(|element| LayoutPoint::new(element.scroll_left() as f32, element.scroll_top() as f32))
        .unwrap_or(LayoutPoint::ZERO);
    let quad = quad_from_client_rect(rect);
    Some(LayoutElementMetrics {
        resize_observer_box: Some(moli_layout::LayoutResizeObserverBox {
            content_rect: moli_layout::LayoutRect::new(0.0, 0.0, size.width, size.height),
            border_size: size,
            horizontal: true,
            effective_zoom: 1.0,
        }),
        offset_parent: compute_mock_offset_parent(runtime, source),
        offset_position: LayoutPoint::new(rect.left as f32, rect.top as f32),
        border_origin_in_viewport_ignoring_css_transforms: LayoutPoint::new(
            rect.left as f32,
            rect.top as f32,
        ),
        offset_size: size,
        content_size: size,
        client_size: size,
        client_border: LayoutPoint::ZERO,
        scroll_size: size,
        scroll_offset: offset,
        minimum_scroll_offset: LayoutPoint::ZERO,
        maximum_scroll_offset: LayoutPoint::ZERO,
        scrollport_size: size,
        scrollport: quad,
        scrollable_overflow: quad,
        is_scroll_container: false,
        allows_user_scroll_x: false,
        allows_user_scroll_y: false,
        clips_overflow: false,
        visible: rect.width > 0.0 && rect.height > 0.0,
        pointer_events: true,
    })
}

fn mock_scroll_into_view_geometry(
    runtime: &PageScriptHost,
    document: DomHandle,
    source: DomHandle,
) -> Option<LayoutScrollIntoViewGeometry<DomHandle>> {
    let target_rect = mock_layout_client_rect_for_node(runtime, source)?;
    let root = runtime
        .dom_host()
        .dom()
        .document_element_handle_for_document(document);
    let scroll_containers = root
        .filter(|root| *root != source)
        .and_then(|root| {
            mock_element_metrics(runtime, root).map(|metrics| LayoutScrollContainerMetrics {
                source: root,
                metrics,
            })
        })
        .into_iter()
        .collect();
    Some(LayoutScrollIntoViewGeometry {
        target_rects: vec![quad_from_client_rect(target_rect)],
        scroll_containers,
    })
}

fn mock_intersection_geometry(
    runtime: &PageScriptHost,
    document: DomHandle,
    target: DomHandle,
    root: Option<DomHandle>,
) -> Option<LayoutIntersectionGeometry> {
    let target_rect = mock_layout_client_rect_for_node(runtime, target)?;
    let (width, height) = runtime.layout_viewport_for_document(document).frame_size();
    let root_rect = root
        .and_then(|root| mock_layout_client_rect_for_node(runtime, root))
        .map(quad_from_client_rect)
        .unwrap_or_else(|| {
            moli_layout::LayoutTransform2D::IDENTITY.map_rect(moli_layout::LayoutRect::new(
                0.0,
                0.0,
                width as f32,
                height as f32,
            ))
        });
    let root_is_layout_ancestor = root.is_none_or(|root| {
        let mut current = Some(target);
        while let Some(candidate) = current {
            if candidate == root {
                return true;
            }
            current = runtime.dom_host().parent_node(candidate);
        }
        false
    });
    Some(LayoutIntersectionGeometry {
        target_rects: vec![quad_from_client_rect(target_rect)],
        root_rect,
        ancestor_clips: Vec::new(),
        to_viewport: moli_layout::LayoutTransform2D::IDENTITY,
        target_has_layout: true,
        target_visible: target_rect.width > 0.0 && target_rect.height > 0.0,
        root_is_scroll_container: false,
        root_is_layout_ancestor,
    })
}
