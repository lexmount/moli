use super::insert_html::plaintext_insertion;
use super::insert_text::{
    EditingInsertionTarget, editing_host_at_boundary, editing_insertion_target,
};
use crate::context_bootstrap::{link_editable_selection, unlink_editable_selection};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    PageScriptHost,
    element::{TextEditInputType, construct_input_event, dispatch_public_event},
    node_owner_document_relevant_context,
};

pub(super) fn unlink_command_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<DomHandle> {
    let EditingInsertionTarget::EditingHost(host) = editing_insertion_target(runtime, document)?
    else {
        return None;
    };
    let selection = runtime.document_editing_selection(document)?;
    [selection.start, selection.end]
        .into_iter()
        .all(|point| !plaintext_insertion(runtime, document, host, point.container))
        .then_some(host)
}

pub(super) fn create_link_command_target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<DomHandle> {
    let host = unlink_command_target(runtime, document)?;
    let dom = runtime.dom_host();
    let inside_link = std::iter::successors(Some(host), |&node| dom.parent_node(node))
        .any(|node| dom.is_html_element_named(node, "a"));
    (!inside_link).then_some(host)
}

pub(super) fn exec_command_link(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    href: Option<&str>,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let target = match href {
        Some("") => return false,
        Some(_) => create_link_command_target(runtime, document),
        None => unlink_command_target(runtime, document),
    };
    let Some(host) = target else {
        return false;
    };
    let Some(context) = node_owner_document_relevant_context(scope, runtime_ptr, host) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let is_editable = |runtime: &PageScriptHost, handle| {
        editing_host_at_boundary(runtime, document, handle) == Some(host)
            && !plaintext_insertion(runtime, document, host, handle)
    };
    let (changed, input_type) = match href {
        Some(href) => (
            link_editable_selection(scope, runtime_ptr, document, host, href, is_editable),
            TextEditInputType::InsertLink,
        ),
        None => (
            unlink_editable_selection(scope, runtime_ptr, document, host, is_editable),
            TextEditInputType::None,
        ),
    };
    let Some(changed) = changed else {
        return false;
    };
    if changed && let Some(event) = construct_input_event(scope, "input", input_type, href) {
        let _ = dispatch_public_event(scope, runtime_ptr, host, event);
    }
    true
}
