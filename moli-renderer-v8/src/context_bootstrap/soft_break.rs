use super::{
    range::native_range_boundary_handles,
    range_algorithms::{range_delete_contents, range_insert_node_at_boundary},
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
    selection_value_for_window,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::ContentEditableState,
    native_bridge::{
        PageScriptHost,
        document::XHTML_NS,
        element::{TextEditInputType, construct_input_event, dispatch_public_event},
    },
    util::{context_host_ptr_from_global_bridge, node_wrapper_from_handle},
};

struct BreakTarget<'s> {
    selection: v8::Local<'s, v8::Object>,
    range: v8::Local<'s, v8::Object>,
    host: DomHandle,
}

fn target<'s>(scope: &mut v8::PinScope<'s, '_>, document: DomHandle) -> Option<BreakTarget<'s>> {
    let selection = selection_value_for_window(scope, scope.get_current_context().global(scope))?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let runtime = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    let dom = runtime.dom_host().dom();
    let host = dom.contenteditable_editing_host(bounds.start.container)?;
    if runtime.dom_host().owner_document_handle(host) != Some(document)
        || dom.contenteditable_editing_host(bounds.end.container) != Some(host)
        || dom.node(host)?.as_element()?.content_editable_state() != ContentEditableState::True
    {
        return None;
    }
    Some(BreakTarget {
        selection,
        range,
        host,
    })
}

pub(crate) fn can_insert_soft_break(scope: &mut v8::PinScope<'_, '_>, document: DomHandle) -> bool {
    target(scope, document).is_some()
}

pub(crate) fn insert_soft_break(scope: &mut v8::PinScope<'_, '_>, document: DomHandle) -> bool {
    insert(scope, document).is_some()
}

fn create_break(runtime: &mut PageScriptHost, document: DomHandle) -> DomHandle {
    runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            document,
            "br".to_owned(),
            XHTML_NS.to_owned(),
            None,
        )
}

fn insert(scope: &mut v8::PinScope<'_, '_>, document: DomHandle) -> Option<()> {
    let before = target(scope, document)?;
    let bounds = native_range_boundary_handles(scope, before.range)?;
    if bounds.start.container != bounds.end.container || bounds.start.offset != bounds.end.offset {
        range_delete_contents(scope, before.range)?;
    }
    let BreakTarget {
        selection,
        range,
        host,
    } = target(scope, document)?;
    if host != before.host {
        return None;
    }
    let point = native_range_boundary_handles(scope, range)?.start;
    let ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &mut *ptr };
    let mut container = point.container;
    let mut offset = point.offset;
    // At a text edge insert next to the node without creating empty split nodes.
    if let Some(text) = runtime.character_data_utf16_units(container)
        && (offset == 0 || offset as usize == text.len())
    {
        let parent = runtime.dom_host().parent_node(container)?;
        let index = runtime
            .dom_host()
            .child_handles(parent)
            .position(|child| child == container)?;
        offset = index as u32 + u32::from(offset > 0);
        container = parent;
    }
    let br = create_break(runtime, document);
    let at = node_wrapper_from_handle(scope, container)?;
    let node = node_wrapper_from_handle(scope, br)?;
    range_insert_node_at_boundary(scope, range, at, offset, node)?;
    let runtime = unsafe { &mut *ptr };
    let parent = runtime.dom_host().parent_node(br)?;
    let next = runtime.dom_host().next_sibling(br);
    let (caret, offset) = if let Some(text) = next.filter(|&next| {
        runtime
            .dom_host()
            .node(next)
            .is_some_and(|node| node.as_text().is_some())
    }) {
        (text, 0)
    } else {
        let index = runtime
            .dom_host()
            .child_handles(parent)
            .position(|child| child == br)?;
        if next.is_none() {
            let padding = create_break(runtime, document);
            if !runtime.append_child(scope, ptr, parent, padding) {
                return None;
            }
        }
        (parent, index as u32 + 1)
    };
    let caret = node_wrapper_from_handle(scope, caret)?;
    if !selection_set_collapsed(scope, selection, caret, offset) {
        return None;
    }
    selection_dispatch_change(scope);
    if let Some(event) =
        construct_input_event(scope, "input", TextEditInputType::InsertLineBreak, None)
    {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(())
}
