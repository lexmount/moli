use smallvec::SmallVec;

use super::PageScriptHost;
use crate::context_bootstrap::{
    TextInsertion, replace_editable_selection_paragraph, replace_editable_selection_text,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, Node, NodeType};
use crate::native_bridge::element::{
    TextEditInputType, construct_input_event, dispatch_public_event, is_text_control_user_editable,
    replace_text_control_selection_with_input_event,
};

pub(super) enum EditingInsertionTarget {
    TextControl(DomHandle),
    EditingHost(DomHandle),
}

pub(super) fn editing_insertion_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<EditingInsertionTarget> {
    if !runtime.document_is_fully_active(document) {
        return None;
    }
    if let Some(control) = runtime.document_selected_text_control(document) {
        return (runtime.active_element_handle() == Some(control)
            && is_text_control_user_editable(runtime, control))
        .then_some(EditingInsertionTarget::TextControl(control));
    }

    let selection = runtime.document_editing_selection(document)?;
    let dom = runtime.dom_host();
    let start = dom.node(selection.start.container)?;
    if !matches!(
        start.node_type(),
        NodeType::Element | NodeType::Text | NodeType::CDataSection
    ) {
        return None;
    }
    let host = editing_host_at_boundary(runtime, document, selection.start.container)?;
    (editing_host_at_boundary(runtime, document, selection.end.container) == Some(host))
        .then_some(EditingInsertionTarget::EditingHost(host))
}

// Paragraph insertion can project a caret to the outside of a control.
// Text replacement and deletion instead require editable text boundaries.
pub(super) fn text_editing_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<EditingInsertionTarget> {
    let target = editing_insertion_target(runtime, document)?;
    if matches!(target, EditingInsertionTarget::EditingHost(_))
        && runtime.selection_has_select_boundary(document)
    {
        return None;
    }
    Some(target)
}

/// In design mode the key event may be delivered to the body while
/// the selection belongs to the document element. Only edit a selection
/// contained in a single host, as for document commands.
#[cfg(feature = "devtools")]
pub(crate) fn editing_host_for_input(
    runtime: &PageScriptHost,
    target: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let target_host = dom.dom().contenteditable_editing_host(target)?;
    let document = dom.owner_document_handle(target)?;
    // Focus survives removeAllRanges(). Without a live editing range there
    // is no keyboard edit to report to beforeinput listeners.
    let EditingInsertionTarget::EditingHost(host) = editing_insertion_target(runtime, document)?
    else {
        return None;
    };
    (host == target_host || runtime.document_design_mode_enabled(document)).then_some(host)
}

// Use the host returned by contenteditable_editing_host. Only a non-editable
// boundary can start a separate editor with a different mode.
pub(crate) fn is_plaintext_editing_host(runtime: &PageScriptHost, host: DomHandle) -> bool {
    let dom = runtime.dom_host();
    if !dom.element(host).is_some_and(|element| {
        element.content_editable_state() == ContentEditableState::PlaintextOnly
    }) {
        return false;
    }
    // In designMode the body represents the document editor.
    !dom.owner_document_handle(host).is_some_and(|document| {
        runtime.document_design_mode_enabled(document)
            && dom
                .node(document)
                .and_then(Node::as_document)
                .is_some_and(|node| node.body_handle(dom.dom(), document) == Some(host))
    })
}

pub(super) fn rich_editing_host_for_selection(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<DomHandle> {
    let EditingInsertionTarget::EditingHost(host) = editing_insertion_target(runtime, document)?
    else {
        return None;
    };
    (!is_plaintext_editing_host(runtime, host)).then_some(host)
}

pub(super) fn editing_host_at_boundary(
    runtime: &PageScriptHost,
    document: DomHandle,
    node: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    if dom.owner_document_handle(node) != Some(document) || !dom.is_connected(node) {
        return None;
    }
    dom.dom().contenteditable_editing_host(node)
}

pub(crate) fn node_has_rich_editing_host(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    node: DomHandle,
) -> bool {
    editing_host_at_boundary(runtime, document, node) == Some(host)
        && !is_plaintext_editing_host(runtime, host)
}

pub(super) fn exec_command_insert_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    replacement: &str,
) -> bool {
    let Some(target) = text_editing_target(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let handle = match target {
        EditingInsertionTarget::TextControl(handle)
        | EditingInsertionTarget::EditingHost(handle) => handle,
    };
    let Some(context) =
        crate::native_bridge::node_owner_document_relevant_context(scope, runtime_ptr, handle)
    else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let input_type = TextEditInputType::InsertText;

    if let EditingInsertionTarget::TextControl(_) = target {
        return replace_text_control_selection_with_input_event(
            scope,
            runtime_ptr,
            handle,
            replacement,
            input_type,
            None,
            false,
        );
    }
    let mut inputs = SmallVec::<[Option<&str>; 1]>::new();
    let completed = 'edit: {
        for (index, line) in replacement.split('\n').enumerate() {
            if index != 0 {
                let Some(inserted) = insert_text_step(scope, runtime_ptr, document, handle, None)
                else {
                    break 'edit false;
                };
                if inserted {
                    inputs.push(None);
                }
            }
            // An empty replacement on its own can delete selected text.
            if !line.is_empty() || replacement.is_empty() {
                let Some(inserted) =
                    insert_text_step(scope, runtime_ptr, document, handle, Some(line))
                else {
                    break 'edit false;
                };
                if inserted {
                    inputs.push(Some(line));
                }
            }
        }
        true
    };
    // Publish input events after editing so their listeners see the final DOM
    // and cannot redirect the remaining segments to a different selection.
    let applied = !inputs.is_empty();
    for data in inputs {
        if let Some(event) = construct_input_event(scope, "input", input_type, data) {
            let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        }
    }
    completed || applied
}

fn insert_text_step(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    line: Option<&str>,
) -> Option<bool> {
    // Reactions to DOM mutations can move or retire the editing target.
    if !matches!(
        text_editing_target(unsafe { &*runtime_ptr }, document),
        Some(EditingInsertionTarget::EditingHost(target)) if target == host
    ) {
        return None;
    }
    let is_editable = |runtime: &PageScriptHost, node| {
        runtime.document_is_fully_active(document)
            && editing_host_at_boundary(runtime, document, node) == Some(host)
    };
    match line {
        Some(line) => replace_editable_selection_text(
            scope,
            runtime_ptr,
            document,
            TextInsertion::InsertText(host),
            line,
            is_editable,
        ),
        None => {
            replace_editable_selection_paragraph(scope, runtime_ptr, document, host, is_editable)
        }
    }
}
