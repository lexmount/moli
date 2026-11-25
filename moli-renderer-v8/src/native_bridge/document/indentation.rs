use super::PageScriptHost;
use super::insert_text::{node_has_rich_editing_host, rich_editing_host_for_selection};
use crate::context_bootstrap::indent_editable_selection;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn exec_command_indent(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    outdent: bool,
) -> bool {
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if indent_editable_selection(
        scope,
        runtime_ptr,
        document,
        host,
        outdent,
        |runtime, node| node_has_rich_editing_host(runtime, document, host, node),
    )
    .is_none()
    {
        return false;
    }

    let input_type = if outdent {
        TextEditInputType::FormatOutdent
    } else {
        TextEditInputType::FormatIndent
    };
    if let Some(event) = construct_input_event(scope, "input", input_type, None) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
