use super::insert_text::{node_has_rich_editing_host, rich_editing_host_for_selection};
use crate::context_bootstrap::remove_editable_selection_formatting;
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    PageScriptHost,
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn exec_command_remove_format(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) -> bool {
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(changed) = remove_editable_selection_formatting(
        scope,
        runtime_ptr,
        document,
        host,
        |runtime, node| node_has_rich_editing_host(runtime, document, host, node),
    ) else {
        return false;
    };
    if changed
        && let Some(event) =
            construct_input_event(scope, "input", TextEditInputType::FormatRemove, None)
    {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
