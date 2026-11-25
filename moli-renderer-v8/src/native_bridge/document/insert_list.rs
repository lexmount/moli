use super::PageScriptHost;
use super::insert_html::plaintext_insertion;
use super::insert_text::{editing_host_at_boundary, rich_editing_host_for_selection};
use crate::context_bootstrap::{
    EditingListKind, EditingListState, editable_selection_list_state,
    toggle_editable_selection_list,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

fn list_node_is_editable(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    node: DomHandle,
) -> bool {
    editing_host_at_boundary(runtime, document, node) == Some(host)
        && !plaintext_insertion(runtime, document, host, node)
}

pub(super) fn list_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<EditingListState> {
    let host = rich_editing_host_for_selection(runtime, document)?;
    editable_selection_list_state(runtime, document, host, |runtime, node| {
        list_node_is_editable(runtime, document, host, node)
    })
}

pub(super) fn exec_command_insert_list(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    kind: EditingListKind,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let Some(host) = rich_editing_host_for_selection(runtime, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(changed) = toggle_editable_selection_list(
        scope,
        runtime_ptr,
        document,
        host,
        kind,
        |runtime, node| list_node_is_editable(runtime, document, host, node),
    ) else {
        return false;
    };
    let input_type = match kind {
        EditingListKind::Ordered => TextEditInputType::InsertOrderedList,
        EditingListKind::Unordered => TextEditInputType::InsertUnorderedList,
    };
    if changed && let Some(event) = construct_input_event(scope, "input", input_type, None) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
