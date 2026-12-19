use super::{
    range::native_range_boundary_handles,
    range_algorithms::{range_delete_contents, range_insert_node_at_boundary},
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
    selection_value_for_window,
};
use crate::{
    document_runtime::{DomHandle, HtmlFragmentCustomElementUpgradeTiming},
    dom::native::{ContentEditableState, Node},
    native_bridge::{
        PageScriptHost,
        element::{TextEditInputType, construct_input_event, dispatch_public_event},
        node_owner_document_relevant_context,
    },
    util::node_wrapper_from_handle,
};

pub(crate) fn rich_host(runtime: &PageScriptHost, document: DomHandle) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let (start, end) = runtime
        .document_selection_snapshot(document)?
        .ordered_in_dom(dom)?;
    let host = dom.dom().contenteditable_editing_host(start.container)?;
    (runtime.document_is_fully_active(document)
        && dom.owner_document_handle(host) == Some(document)
        && dom.dom().contenteditable_editing_host(end.container) == Some(host)
        && dom.node(host)?.as_element()?.content_editable_state() == ContentEditableState::True)
        .then_some(host)
}

fn parse_fragment(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut PageScriptHost,
    document: DomHandle,
    context: DomHandle,
    markup: &str,
) -> Option<DomHandle> {
    let runtime = unsafe { &mut *ptr };
    let fragment = runtime.build_fragment_from_html(
        scope,
        ptr,
        document,
        context,
        markup,
        true,
        HtmlFragmentCustomElementUpgradeTiming::AfterInsertion,
    )?;
    // Drop document-level metadata from pasted content before connecting
    // the fragment to the editing host.
    let dom = runtime.dom_host_mut();
    let mut pending = dom.child_handles(fragment).collect::<Vec<_>>();
    while let Some(child) = pending.pop() {
        let Some(element) = dom.node(child).and_then(Node::as_element) else {
            continue;
        };
        if matches!(
            (element.namespace(), element.local_name()),
            (
                "http://www.w3.org/1999/xhtml",
                "base" | "link" | "meta" | "style" | "title"
            ) | ("http://www.w3.org/2000/svg", "style")
        ) {
            let parent = dom.parent_node(child)?;
            dom.remove_child_without_mutation_effects(parent, child);
        } else {
            pending.extend(dom.child_handles(child));
        }
    }

    Some(fragment)
}

pub(crate) fn insert(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut PageScriptHost,
    document: DomHandle,
    markup: &str,
) -> Option<()> {
    let runtime = unsafe { &*ptr };
    let host = rich_host(runtime, document)?;
    let realm = node_owner_document_relevant_context(scope, ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let global = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, global)?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let dom = unsafe { &*ptr }.dom_host();
    let start = bounds.start.container;
    let context = if dom.node(start)?.is_element() {
        start
    } else {
        dom.parent_node(start)?
    };
    let fragment = parse_fragment(scope, ptr, document, context, markup)?;
    let runtime = unsafe { &*ptr };
    if rich_host(runtime, document) != Some(host) {
        return None;
    }
    let last = runtime.dom_host().child_handles_reversed(fragment).next();
    let collapsed =
        bounds.start.container == bounds.end.container && bounds.start.offset == bounds.end.offset;
    if !collapsed {
        range_delete_contents(scope, range)?;
    } else if last.is_none() {
        return Some(());
    }
    if let Some(last) = last {
        if rich_host(unsafe { &*ptr }, document) != Some(host)
            || !selection_range(scope, selection)?.strict_equals(range.into())
        {
            return None;
        }
        let point = native_range_boundary_handles(scope, range)?.start;
        let container = node_wrapper_from_handle(scope, point.container)?;
        let node = node_wrapper_from_handle(scope, fragment)?;
        range_insert_node_at_boundary(scope, range, container, point.offset, node)?;
        let dom = unsafe { &*ptr }.dom_host();
        let parent = dom.parent_node(last)?;
        if dom.dom().contenteditable_editing_host(parent) != Some(host) {
            return None;
        }
        let offset = dom.child_index(parent, last)? as u32 + 1;
        let caret = node_wrapper_from_handle(scope, parent)?;
        if !selection_set_collapsed(scope, selection, caret, offset) {
            return None;
        }
        selection_dispatch_change(scope);
    }
    if let Some(event) = construct_input_event(scope, "input", TextEditInputType::None, None) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(())
}
