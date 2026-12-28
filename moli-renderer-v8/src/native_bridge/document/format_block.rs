use super::PageScriptHost;
use super::insert_text::{node_has_rich_editing_host, rich_editing_host_for_selection};
use crate::context_bootstrap::{
    FormatBlockState, editable_selection_format_block_state, format_block_host_allows_children,
    format_editable_selection,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn format_block_command_host(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<DomHandle> {
    let host = rich_editing_host_for_selection(runtime, document)?;
    format_block_host_allows_children(runtime, host).then_some(host)
}

pub(super) fn format_block_command_state(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<FormatBlockState> {
    let host = format_block_command_host(runtime, document)?;
    editable_selection_format_block_state(runtime, document, host, |runtime, node| {
        node_has_rich_editing_host(runtime, document, host, node)
    })
}

pub(super) fn exec_command_format_block(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    tag: &str,
) -> bool {
    let Some(host) = format_block_command_host(unsafe { &*runtime_ptr }, document) else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(changed) =
        format_editable_selection(scope, runtime_ptr, document, host, tag, |runtime, node| {
            node_has_rich_editing_host(runtime, document, host, node)
        })
    else {
        return false;
    };
    if changed
        && let Some(event) = construct_input_event(scope, "input", TextEditInputType::None, None)
    {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
