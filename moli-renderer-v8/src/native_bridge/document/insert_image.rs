use super::insert_html::plaintext_insertion;
use super::insert_text::{editing_host_at_boundary, rich_editing_host_for_selection};
use crate::context_bootstrap::replace_editable_selection_with_image;
use crate::document_runtime::DomHandle;
use crate::dom::native::DomStringValue;
use crate::native_bridge::element::{
    TextEditInputType, construct_input_event, dispatch_public_event,
};
use crate::native_bridge::{PageScriptHost, node_owner_document_relevant_context};

pub(super) fn exec_command_insert_image(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    source: &DomStringValue,
) -> bool {
    if source.is_empty() {
        return false;
    }
    let Some(host) = rich_editing_host_for_selection(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let is_editable = |runtime: &PageScriptHost, node| {
        runtime.document_is_fully_active(document)
            && editing_host_at_boundary(runtime, document, node) == Some(host)
            && !plaintext_insertion(runtime, document, host, node)
    };
    if replace_editable_selection_with_image(
        scope,
        runtime_ptr,
        document,
        host,
        source,
        is_editable,
    )
    .is_none()
    {
        return false;
    }
    if let Some(event) = construct_input_event(scope, "input", TextEditInputType::None, None) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
