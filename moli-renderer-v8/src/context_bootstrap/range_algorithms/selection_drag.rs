use super::*;

/// Clicks and drags use the same selected fragments, including for a
/// backwards selection. Only a drag needs to serialize the selected text.
fn selection_boundaries_at_point(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    selection: native_bridge::DocumentSelectionSnapshot,
    x: f64,
    y: f64,
) -> Option<RangeBoundaryHandles> {
    let (start, end) = selection.ordered_in_dom(runtime.dom_host())?;
    if start == end {
        return None;
    }
    let boundaries = RangeBoundaryHandles {
        start: RangeBoundaryHandle {
            container: start.container,
            offset: start.offset,
        },
        end: RangeBoundaryHandle {
            container: end.container,
            offset: end.offset,
        },
    };
    let rects = geometry::native_range_client_rects_for_boundaries(scope, boundaries)?.ok()?;
    if !rects.iter().any(|rect| {
        rect.width > 0.0
            && rect.height > 0.0
            && x >= rect.left
            && x <= rect.right
            && y >= rect.top
            && y <= rect.bottom
    }) {
        return None;
    }
    Some(boundaries)
}

pub(crate) fn selection_contains_point(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    selection: native_bridge::DocumentSelectionSnapshot,
    point: moli_layout::LayoutPoint,
) -> bool {
    selection_boundaries_at_point(scope, runtime, selection, point.x.into(), point.y.into())
        .is_some()
}

pub(crate) struct NativeSelectionDragSnapshot {
    pub(crate) document: DomHandle,
    pub(crate) start: DomHandle,
    pub(crate) start_offset: u32,
    pub(crate) end: DomHandle,
    pub(crate) end_offset: u32,
    pub(crate) text: String,
}

pub(crate) fn document_selection_drag_snapshot_at_point(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
) -> Option<NativeSelectionDragSnapshot> {
    let runtime = unsafe { &*runtime_ptr };
    let document = runtime.dom_host().owner_document_handle(handle)?;
    let selection = runtime.document_selection_snapshot(document)?;
    let boundaries = selection_boundaries_at_point(scope, runtime, selection, x, y)?;
    let text = text::range_selection_string_contents_for_boundaries(scope, boundaries)
        .filter(|text| !text.is_empty())?;
    let RangeBoundaryHandles { start, end } = boundaries;
    Some(NativeSelectionDragSnapshot {
        document,
        start: start.container,
        start_offset: start.offset,
        end: end.container,
        end_offset: end.offset,
        text,
    })
}
