use super::InputDocument;
use crate::{
    context_bootstrap::{
        selection_contains_point, selection_value_for_window, set_editing_host_caret,
    },
    document_runtime::DomHandle,
    native_bridge::{self, PageScriptHost, SelectionBoundarySnapshot},
};

#[derive(Clone, Copy)]
struct MouseEditingHost {
    editor: DomHandle,
    document: InputDocument,
}

impl MouseEditingHost {
    fn is_focused(self, host: &PageScriptHost) -> bool {
        self.document.contains(host, self.editor)
            && host.active_element_handle() == Some(self.editor)
    }

    fn normalize_position(
        self,
        host: &PageScriptHost,
        source: DomHandle,
        offset: usize,
        at_source_start: bool,
    ) -> Option<SelectionBoundarySnapshot> {
        let dom = host.dom_host();
        if !self.document.contains(host, source)
            || dom.is_inert_in_document(source)
            || native_bridge::element::contenteditable_editing_host(host, source)
                != Some(self.editor)
        {
            return None;
        }
        let text = dom.node(source)?.as_text()?.data();
        let offset = moli_layout::text_caret_offset(text, offset, at_source_start)?;
        Some(SelectionBoundarySnapshot {
            container: source,
            offset: u32::try_from(offset).ok()?,
        })
    }

    fn caret_at(
        self,
        host: &PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<Option<SelectionBoundarySnapshot>, moli_layout::LayoutError> {
        // A nearby text fragment can belong to a non-editable placeholder.
        let caret =
            native_bridge::element::observable_caret_position(host, self.document.handle, point)?;
        Ok(caret.and_then(|caret| {
            self.normalize_position(
                host,
                caret.source,
                caret.utf16_offset?,
                caret.at_source_start,
            )
        }))
    }

    fn apply(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        position: SelectionBoundarySnapshot,
    ) {
        let host = unsafe { &*host_ptr };
        if host
            .document_selection_snapshot(self.document.handle)
            .is_some_and(|range| range.start == position && range.end == position)
        {
            return;
        }
        let Some(context) =
            native_bridge::node_owner_document_relevant_context(scope, host_ptr, self.editor)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let window = scope.get_current_context().global(scope);
        if let Some(selection) = selection_value_for_window(scope, window) {
            set_editing_host_caret(scope, selection, position.container, position.offset);
        }
    }
}

/// A press inside a selection may start a drag. Retain the selection, but
/// resolve the insertion point only after the mouseup listeners have run.
#[derive(Clone, Copy)]
pub(in crate::script_vm) struct PendingSelectionCollapse {
    target: MouseEditingHost,
    selection: native_bridge::DocumentSelectionSnapshot,
}

impl PendingSelectionCollapse {
    pub(super) fn release(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        point: moli_layout::LayoutPoint,
    ) -> Result<(), moli_layout::LayoutError> {
        let host = unsafe { &*host_ptr };
        if self.target.is_focused(host)
            && host.document_selection_snapshot(self.target.document.handle) == Some(self.selection)
            && let Some(position) = self.target.caret_at(host, point)?
        {
            self.target.apply(scope, host_ptr, position);
        }
        Ok(())
    }
}

/// Resolve the position after mousedown and focus handlers have run. Only
/// mouse selection dispatches selectstart, including in an already focused host.
pub(super) fn place_mouse_caret_in_editing_host(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    hit: DomHandle,
    painted: Option<DomHandle>,
    point: moli_layout::LayoutPoint,
    selection_before_focus: Option<native_bridge::DocumentSelectionSnapshot>,
) -> Result<Option<PendingSelectionCollapse>, moli_layout::LayoutError> {
    use native_bridge::element::{
        construct_simple_event_for_target, contenteditable_editing_host, dispatch_public_event,
    };

    // SAFETY: the input dispatch owns the live host for the current isolate.
    let host = unsafe { &*host_ptr };
    let dom = host.dom_host();
    let Some(editor) = host.active_element_handle() else {
        return Ok(None);
    };
    if contenteditable_editing_host(host, hit) != Some(editor) || !dom.is_connected(hit) {
        return Ok(None);
    }
    let Some(document) = InputDocument::for_target(host, hit) else {
        return Ok(None);
    };
    let target = MouseEditingHost { editor, document };
    let document = document.handle;
    let range = host
        .document_selection_snapshot(document)
        .filter(|selection| selection.start != selection.end);
    // A range created by focus or focusin belongs to the page. A press
    // outside it still fires selectstart, but neither press nor release
    // should collapse it.
    let selected_on_focus = range.is_some() && range != selection_before_focus;
    if let Some(selection) = range
        && selection_contains_point(scope, host, selection, point)
    {
        return Ok((!selected_on_focus).then_some(PendingSelectionCollapse { target, selection }));
    }

    let Some(position) = target.caret_at(host, point)? else {
        return Ok(None);
    };
    // Text hits target the text node. Blank space targets the hit element,
    // even when the nearest caret is at the end of a descendant's text.
    let event_target = painted
        .filter(|node| *node == position.container)
        .unwrap_or(hit);
    let Some(event) = construct_simple_event_for_target(
        scope,
        host_ptr,
        event_target,
        "selectstart",
        true,
        true,
        false,
    ) else {
        return Ok(None);
    };
    if !dispatch_public_event(scope, host_ptr, event_target, event).allows_default()
        || selected_on_focus
    {
        return Ok(None);
    }

    let host = unsafe { &*host_ptr };
    if !target.is_focused(host) {
        return Ok(None);
    }
    let Some(position) =
        target.normalize_position(host, position.container, position.offset as usize, false)
    else {
        return Ok(None);
    };
    // Preserve the original DOM boundary across reflow. If it disappeared
    // from layout, a nearby visible fragment in the same editor may replace it.
    host.ensure_observable_document_layout(document)?;
    let visible = host.with_latest_layout_tree_for_document(document, |tree| {
        tree.is_caret_candidate(position.container, position.offset as usize)
    });
    if visible == Some(true) {
        target.apply(scope, host_ptr, position);
    } else if let Some(replacement) = target.caret_at(host, point)? {
        target.apply(scope, host_ptr, replacement);
    }
    Ok(None)
}
