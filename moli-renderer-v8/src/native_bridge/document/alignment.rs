use super::PageScriptHost;
use super::insert_text::{node_has_rich_editing_host, rich_editing_host_for_selection};
use crate::context_bootstrap::{
    EditingAlignment, EditingAlignmentState, align_editable_selection,
    editable_selection_alignment_state,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn alignment_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<EditingAlignmentState> {
    let host = rich_editing_host_for_selection(runtime, document)?;
    editable_selection_alignment_state(runtime, document, host, |runtime, node| {
        node_has_rich_editing_host(runtime, document, host, node)
    })
}

pub(super) fn exec_command_align(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    alignment: EditingAlignment,
) -> bool {
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if align_editable_selection(
        scope,
        runtime_ptr,
        document,
        host,
        alignment,
        |runtime, node| node_has_rich_editing_host(runtime, document, host, node),
    )
    .is_none()
    {
        return false;
    }

    let input_type = match alignment {
        EditingAlignment::Center => TextEditInputType::FormatJustifyCenter,
        EditingAlignment::Justify => TextEditInputType::FormatJustifyFull,
        EditingAlignment::Left => TextEditInputType::FormatJustifyLeft,
        EditingAlignment::Right => TextEditInputType::FormatJustifyRight,
    };
    if let Some(event) = construct_input_event(scope, "input", input_type, None) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
