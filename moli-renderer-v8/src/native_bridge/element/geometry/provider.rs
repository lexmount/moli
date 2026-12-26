use std::collections::HashSet;

use moli_layout::{
    EventRelativePosition, LayoutAnswers, LayoutBoxModel, LayoutCaretPosition,
    LayoutDocumentMetrics, LayoutElementMetrics, LayoutError, LayoutFlushReason, LayoutHit,
    LayoutPoint, LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutResolvedGridTracks,
    LayoutScrollIntoViewGeometry,
};

use super::super::styles::StyleObservation;
use super::client_rect::{ClientRect, union_client_rect, zero_client_rect};
use super::mock::{answer_queries as answer_mock_queries, answer_query as answer_mock_query};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{LayoutQueryMode, PageScriptHost},
    style_engine::AncestorQueries,
};

fn query_source(
    runtime: &PageScriptHost,
    source: DomHandle,
    query: LayoutQuery<DomHandle>,
) -> Result<Option<LayoutQueryAnswer<DomHandle>>, LayoutError> {
    if !runtime.dom_host().is_connected(source) {
        return Ok(None);
    }
    let Some(document) = runtime.layout_document_for_source(source) else {
        return Ok(None);
    };
    match observable_geometry_query(runtime, document, &query) {
        Ok(answer) => Ok(Some(answer)),
        Err(LayoutError::NoLayoutSnapshot) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn observable_geometry_query(
    runtime: &PageScriptHost,
    document: DomHandle,
    query: &LayoutQuery<DomHandle>,
) -> Result<LayoutQueryAnswer<DomHandle>, LayoutError> {
    geometry_query(runtime, document, query, LayoutQueryMode::Observable)
}

fn geometry_query(
    runtime: &PageScriptHost,
    document: DomHandle,
    query: &LayoutQuery<DomHandle>,
    mode: LayoutQueryMode,
) -> Result<LayoutQueryAnswer<DomHandle>, LayoutError> {
    if runtime.layout_policy().uses_real_layout() {
        runtime.answer_layout_query_for_document(document, query, mode)
    } else {
        Ok(answer_mock_query(runtime, document, query))
    }
}

pub(crate) fn observable_geometry_batch(
    runtime: &PageScriptHost,
    document: DomHandle,
    batch: &LayoutQueryBatch<DomHandle>,
) -> Result<LayoutAnswers<DomHandle>, LayoutError> {
    geometry_batch(runtime, document, batch, LayoutQueryMode::Observable)
}

/// Style and observer sampling never initializes layout as a side effect.
pub(crate) fn published_geometry_batch(
    runtime: &PageScriptHost,
    document: DomHandle,
    batch: &LayoutQueryBatch<DomHandle>,
) -> Result<LayoutAnswers<DomHandle>, LayoutError> {
    geometry_batch(runtime, document, batch, LayoutQueryMode::Published)
}

fn geometry_batch(
    runtime: &PageScriptHost,
    document: DomHandle,
    batch: &LayoutQueryBatch<DomHandle>,
    mode: LayoutQueryMode,
) -> Result<LayoutAnswers<DomHandle>, LayoutError> {
    if runtime.layout_policy().uses_real_layout() {
        runtime.answer_layout_for_document(document, batch, mode)
    } else {
        Ok(answer_mock_queries(
            runtime,
            document,
            LayoutFlushReason::SynchronousGeometry,
            batch,
        ))
    }
}

pub(crate) fn observable_document_metrics(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Result<LayoutDocumentMetrics, LayoutError> {
    match observable_geometry_query(runtime, document, &LayoutQuery::DocumentMetrics)? {
        LayoutQueryAnswer::DocumentMetrics(metrics) => Ok(metrics),
        _ => Err(provider_contract_error("document metrics")),
    }
}

pub(crate) fn read_client_rects(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<impl Iterator<Item = ClientRect> + use<>, LayoutError> {
    let quads = match query_source(runtime, source, LayoutQuery::ClientRects { source })? {
        Some(LayoutQueryAnswer::ClientRects(rects)) => rects,
        None => Vec::new(),
        _ => return Err(provider_contract_error("client rects")),
    };
    Ok(quads.into_iter().map(ClientRect::from))
}

pub(crate) fn observable_sources_with_fragments(
    styles: &mut StyleObservation<'_>,
    document: DomHandle,
    sources: &[DomHandle],
) -> Result<HashSet<DomHandle>, LayoutError> {
    if sources.is_empty() {
        return Ok(HashSet::new());
    }
    let runtime = styles.runtime();
    if !runtime.layout_policy().uses_real_layout() {
        let mut ancestors = (sources.len() > 1).then(AncestorQueries::default);
        return Ok(sources
            .iter()
            .copied()
            .filter(|&source| {
                super::mock::mock_text_has_fragment(styles, ancestors.as_mut(), source)
            })
            .collect());
    }
    let queries = sources
        .iter()
        .copied()
        .map(|source| LayoutQuery::ContentQuads { source })
        .collect();
    let answers = observable_geometry_batch(runtime, document, &LayoutQueryBatch::new(queries))?;
    if answers.answers.len() != sources.len() {
        return Err(provider_contract_error("rendered source fragment"));
    }
    let mut rendered = HashSet::new();
    for (source, answer) in sources.iter().copied().zip(answers.answers) {
        match answer {
            LayoutQueryAnswer::ContentQuads(quads) => {
                if !quads.is_empty() {
                    rendered.insert(source);
                }
            }
            _ => return Err(provider_contract_error("rendered source fragment")),
        }
    }
    Ok(rendered)
}

pub(crate) fn read_bounding_client_rect(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<ClientRect, LayoutError> {
    Ok(read_client_rects(runtime, source)?
        .reduce(union_client_rect)
        .unwrap_or_else(zero_client_rect))
}

pub(crate) fn observable_bounding_client_rects(
    runtime: &PageScriptHost,
    sources: &[DomHandle],
) -> Result<Vec<ClientRect>, LayoutError> {
    let Some((&first, rest)) = sources.split_first() else {
        return Ok(Vec::new());
    };
    if !runtime.dom_host().is_connected(first) {
        return Ok(vec![zero_client_rect(); sources.len()]);
    }
    let Some(document) = runtime.layout_document_for_source(first) else {
        return Ok(vec![zero_client_rect(); sources.len()]);
    };
    if rest.iter().any(|source| {
        runtime.layout_document_for_source(*source) != Some(document)
            || !runtime.dom_host().is_connected(*source)
    }) {
        return Err(LayoutError::source_contract(
            "geometry batch",
            "bounding-client-rect sources do not share one connected document",
        ));
    }
    let queries = sources
        .iter()
        .copied()
        .map(|source| LayoutQuery::ClientRects { source })
        .collect();
    let answers =
        match observable_geometry_batch(runtime, document, &LayoutQueryBatch::new(queries)) {
            Ok(answers) => answers,
            Err(LayoutError::NoLayoutSnapshot) => {
                return Ok(vec![zero_client_rect(); sources.len()]);
            }
            Err(error) => return Err(error),
        };
    if answers.answers.len() != sources.len() {
        return Err(provider_contract_error("bounding client rects"));
    }
    answers
        .answers
        .into_iter()
        .map(|answer| match answer {
            LayoutQueryAnswer::ClientRects(rects) => Ok(rects
                .into_iter()
                .map(ClientRect::from)
                .reduce(union_client_rect)
                .unwrap_or_else(zero_client_rect)),
            _ => Err(provider_contract_error("bounding client rects")),
        })
        .collect()
}

pub(crate) fn read_box_model(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<Option<LayoutBoxModel>, LayoutError> {
    match query_source(runtime, source, LayoutQuery::BoxModel { source })? {
        Some(LayoutQueryAnswer::BoxModel(model)) => Ok(model),
        None => Ok(None),
        _ => Err(provider_contract_error("box model")),
    }
}

pub(crate) fn observable_event_relative_position(
    runtime: &PageScriptHost,
    source: DomHandle,
    point: LayoutPoint,
    page_point: LayoutPoint,
) -> Result<EventRelativePosition, LayoutError> {
    let dom_host = runtime.dom_host();
    let ancestors = std::iter::successors(dom_host.parent_node(source), |&node| {
        dom_host.parent_node(node)
    })
    .collect();
    let query = LayoutQuery::EventRelativePosition {
        source,
        ancestors,
        point,
        page_point,
    };
    match query_source(runtime, source, query)? {
        Some(LayoutQueryAnswer::EventRelativePosition(position)) => Ok(position),
        None => Ok(EventRelativePosition {
            offset: page_point,
            layer: page_point,
        }),
        _ => Err(provider_contract_error("event relative position")),
    }
}

pub(crate) fn read_element_metrics(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<Option<LayoutElementMetrics<DomHandle>>, LayoutError> {
    match query_source(runtime, source, LayoutQuery::ElementMetrics { source })? {
        Some(LayoutQueryAnswer::ElementMetrics(metrics)) => Ok(metrics),
        None => Ok(None),
        _ => Err(provider_contract_error("element metrics")),
    }
}

pub(super) fn read_offset_size(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<Option<moli_layout::LayoutSize>, LayoutError> {
    match query_source(runtime, source, LayoutQuery::OffsetSize { source })? {
        Some(LayoutQueryAnswer::OffsetSize(size)) => Ok(size),
        None => Ok(None),
        _ => Err(provider_contract_error("offset size")),
    }
}

pub(in crate::native_bridge) fn committed_transform(
    runtime: &PageScriptHost,
    handle: DomHandle,
    computed: &style::properties::ComputedValues,
) -> Option<style::properties::PropertyDeclaration> {
    use style::properties::PropertyDeclaration;
    use style::values::{computed::ToComputedValue, generics::transform::Transform};

    let matrix = resolved_transform_operation(computed, || {
        transform_reference_box(runtime, handle, computed)
    })?;
    let transform = Transform(vec![matrix].into());
    Some(PropertyDeclaration::Transform(
        ToComputedValue::from_computed_value(&transform),
    ))
}

pub(in crate::native_bridge::element) fn transform_reference_box(
    runtime: &PageScriptHost,
    handle: DomHandle,
    computed: &style::properties::ComputedValues,
) -> Option<moli_layout::LayoutSize> {
    use style::values::computed::TransformBox;
    let metrics = read_element_metrics(runtime, handle).ok()??;
    Some(match computed.get_box().transform_box {
        TransformBox::ContentBox | TransformBox::FillBox => metrics.content_size,
        _ => metrics.offset_size,
    })
}

pub(in crate::native_bridge::element) fn resolved_transform_matrix(
    computed: &style::properties::ComputedValues,
    reference_size: impl FnOnce() -> Option<moli_layout::LayoutSize>,
) -> Option<String> {
    use style_traits::ToCss;

    if computed.get_box().transform.0.is_empty() {
        return Some("none".to_owned());
    }
    Some(resolved_transform_operation(computed, reference_size)?.to_css_string())
}

fn resolved_transform_operation(
    computed: &style::properties::ComputedValues,
    reference_size: impl FnOnce() -> Option<moli_layout::LayoutSize>,
) -> Option<style::values::computed::TransformOperation> {
    use style::properties::{LonghandId, PropertyId};
    use style::values::{
        computed::{TransformOperation as Op, length::Length, transform::Matrix3D},
        resolved::{Context, ToResolvedValue},
    };

    let transform = &computed.get_box().transform;
    let needs_box = transform.0.iter().any(|op| match op {
        Op::Translate(x, y) | Op::Translate3D(x, y, _) => x.has_percentage() || y.has_percentage(),
        Op::TranslateX(v) | Op::TranslateY(v) => v.has_percentage(),
        Op::InterpolateMatrix { .. } => true,
        _ => false,
    });
    let reference = if needs_box {
        let size = reference_size()?;
        Some(euclid::default::Rect::new(
            euclid::default::Point2D::new(Length::new(0.0), Length::new(0.0)),
            euclid::default::Size2D::new(Length::new(size.width), Length::new(size.height)),
        ))
    } else {
        None
    };
    // The reference box is in CSS pixels. Resolve absolute lengths into
    // the same space before composing translations and perspective.
    let unzoomed = (!computed.effective_zoom.is_one()).then(|| {
        transform.clone().to_resolved_value(&Context {
            style: computed,
            for_property: PropertyId::NonCustom(LonghandId::Transform.into()),
            current_longhand: Some(LonghandId::Transform),
        })
    });
    let (matrix, _) = unzoomed
        .as_ref()
        .unwrap_or(transform)
        .to_transform_3d_matrix(reference.as_ref())
        .ok()?;
    let matrix = Matrix3D::from(matrix);
    Some(matrix.into_2d().map_or(Op::Matrix3D(matrix), Op::Matrix))
}

pub(crate) fn observable_used_grid_tracks(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<Option<LayoutResolvedGridTracks>, LayoutError> {
    if !runtime.dom_host().is_connected(source) {
        return Ok(None);
    }
    let Some(document) = runtime.layout_document_for_source(source) else {
        return Ok(None);
    };
    let answer = match geometry_query(
        runtime,
        document,
        &LayoutQuery::UsedGridTracks { source },
        LayoutQueryMode::Published,
    ) {
        Ok(answer) => answer,
        Err(LayoutError::NoLayoutSnapshot) => return Ok(None),
        Err(error) => return Err(error),
    };
    match answer {
        LayoutQueryAnswer::UsedGridTracks(tracks) => Ok(tracks),
        _ => Err(provider_contract_error("used Grid tracks")),
    }
}

pub(crate) fn read_scroll_into_view_geometry(
    runtime: &PageScriptHost,
    source: DomHandle,
) -> Result<Option<LayoutScrollIntoViewGeometry<DomHandle>>, LayoutError> {
    match query_source(
        runtime,
        source,
        LayoutQuery::ScrollIntoViewGeometry { source },
    )? {
        Some(LayoutQueryAnswer::ScrollIntoViewGeometry(geometry)) => Ok(geometry),
        None => Ok(None),
        _ => Err(provider_contract_error("scroll-into-view geometry")),
    }
}

pub(crate) fn observable_caret_position(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: LayoutPoint,
) -> Result<Option<LayoutCaretPosition<DomHandle>>, LayoutError> {
    let answers = observable_geometry_batch(
        runtime,
        document,
        &LayoutQueryBatch::new(vec![
            LayoutQuery::DocumentMetrics,
            LayoutQuery::CaretPosition { point },
        ]),
    )?;
    let mut answers = answers.answers.into_iter();
    match (answers.next(), answers.next()) {
        (
            Some(LayoutQueryAnswer::DocumentMetrics(metrics)),
            Some(LayoutQueryAnswer::CaretPosition(position)),
        ) => {
            let inside_viewport = metrics.viewport.contains(point);
            Ok(inside_viewport.then_some(position).flatten())
        }
        _ => Err(provider_contract_error("caret position")),
    }
}

pub(crate) fn observable_hit_test_all(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: LayoutPoint,
    ignore_pointer_events_none: bool,
) -> Result<(LayoutDocumentMetrics, Vec<LayoutHit<DomHandle>>), LayoutError> {
    let answers = observable_geometry_batch(
        runtime,
        document,
        &LayoutQueryBatch::new(vec![
            LayoutQuery::DocumentMetrics,
            LayoutQuery::HitTestAll {
                point,
                ignore_pointer_events_none,
            },
        ]),
    )?;
    let mut answers = answers.answers.into_iter();
    match (answers.next(), answers.next()) {
        (
            Some(LayoutQueryAnswer::DocumentMetrics(metrics)),
            Some(LayoutQueryAnswer::HitTestAll(hits)),
        ) => Ok((metrics, hits)),
        _ => Err(provider_contract_error("complete hit test")),
    }
}

pub(super) fn provider_contract_error(answer: &str) -> LayoutError {
    LayoutError::source_contract(
        "renderer geometry provider",
        format!("returned a mismatched {answer} answer"),
    )
}

/// Resolve the foremost painted hit and the viewport sampled by the same
/// frozen layout pass. Single-point DOM APIs consume this query while
/// penetrating-list APIs use `observable_hit_test_all`.
pub(crate) fn observable_hit_test(
    runtime: &PageScriptHost,
    document: DomHandle,
    point: LayoutPoint,
    ignore_pointer_events_none: bool,
) -> Result<
    (
        moli_layout::LayoutDocumentMetrics,
        Option<LayoutHit<DomHandle>>,
    ),
    LayoutError,
> {
    let answers = observable_geometry_batch(
        runtime,
        document,
        &LayoutQueryBatch::new(vec![
            LayoutQuery::DocumentMetrics,
            LayoutQuery::HitTest {
                point,
                ignore_pointer_events_none,
            },
        ]),
    )?;
    let mut answers = answers.answers.into_iter();
    match (answers.next(), answers.next()) {
        (
            Some(LayoutQueryAnswer::DocumentMetrics(metrics)),
            Some(LayoutQueryAnswer::HitTest(hit)),
        ) => Ok((metrics, hit)),
        _ => Err(provider_contract_error("hit test")),
    }
}

pub(in crate::native_bridge) fn element_for_hit_source(
    runtime: &PageScriptHost,
    mut source: DomHandle,
) -> Option<DomHandle> {
    loop {
        let node = runtime.dom_host().node(source)?;
        if node.is_element() {
            return Some(source);
        }
        let parent = node.parent_node()?;
        if runtime.dom_host().is_shadow_root(parent) {
            return runtime.dom_host().shadow_root_host(parent);
        }
        source = parent;
    }
}

pub(super) fn is_live_hit_source(
    runtime: &PageScriptHost,
    source: DomHandle,
    ignore_inert: bool,
) -> bool {
    let dom = runtime.dom_host();
    dom.is_connected(source) && (ignore_inert || !dom.is_inert_in_document(source))
}

pub(in crate::native_bridge) fn live_interaction_target(
    runtime: &PageScriptHost,
    source: DomHandle,
    ignore_inert: bool,
) -> Option<DomHandle> {
    // Slotted text can be inside a modal dialog while its DOM parent is inert.
    if !is_live_hit_source(runtime, source, ignore_inert) {
        return None;
    }
    element_for_hit_source(runtime, source)
}

/// Resolve a single pointing target. Penetrating lists still enumerate the
/// painted image, and input retains that image as the painted source.
pub(in crate::native_bridge) fn live_point_target(
    runtime: &PageScriptHost,
    hit: LayoutHit<DomHandle>,
    ignore_inert: bool,
) -> Option<DomHandle> {
    let target = live_interaction_target(runtime, hit.source, ignore_inert)?;
    let dom = runtime.dom_host();
    let Some(map) = dom.image_map_for_image(target) else {
        return Some(target);
    };
    let area = dom.owner_document_handle(target).and_then(|document| {
        runtime
            .with_latest_layout_tree_for_document(document, |tree| {
                let fragment = tree.fragment(hit.fragment?)?;
                let moli_layout::LayoutFragmentKind::Box { box_id } = fragment.kind else {
                    return None;
                };
                // The hit already accounts for scroll and transforms. Map coordinates
                // are CSS pixels on the displayed image, independent of natural size.
                let geometry = tree.box_geometry(box_id)?;
                let x = (hit.local_point.x - geometry.border_box.x) / geometry.effective_zoom;
                let y = (hit.local_point.y - geometry.border_box.y) / geometry.effective_zoom;
                dom.image_map_area_at(map, f64::from(x), f64::from(y))
            })
            .flatten()
    });
    Some(
        area.filter(|&handle| is_live_hit_source(runtime, handle, ignore_inert))
            .unwrap_or(target),
    )
}
