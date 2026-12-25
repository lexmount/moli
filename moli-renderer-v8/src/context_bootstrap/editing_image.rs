use super::{
    range::native_range_boundary_handles,
    range_algorithms::{range_delete_contents, range_insert_node_at_boundary},
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
    selection_value_for_window,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::{ContentEditableState, Element},
    native_bridge::{
        document::XHTML_NS,
        element::{TextEditInputType, construct_input_event, dispatch_public_event},
    },
    util::{context_host_ptr_from_global_bridge, node_wrapper_from_handle},
};

struct InsertionTarget<'s> {
    selection: v8::Local<'s, v8::Object>,
    range: v8::Local<'s, v8::Object>,
    host: DomHandle,
}

fn target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: DomHandle,
) -> Option<InsertionTarget<'s>> {
    let selection = selection_value_for_window(scope, scope.get_current_context().global(scope))?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let runtime = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    let dom = runtime.dom_host().dom();
    let host = dom.contenteditable_editing_host(bounds.start.container)?;
    if !runtime.document_is_fully_active(document)
        || runtime.dom_host().owner_document_handle(host) != Some(document)
        || dom.contenteditable_editing_host(bounds.end.container) != Some(host)
        || dom.node(host)?.as_element()?.content_editable_state() != ContentEditableState::True
    {
        return None;
    }
    Some(InsertionTarget {
        selection,
        range,
        host,
    })
}

fn requires_text_break(element: &Element) -> bool {
    element.namespace() == XHTML_NS && matches!(element.local_name(), "title" | "style" | "script")
}

fn allows_inline_editing_content(element: &Element) -> bool {
    element.namespace() == XHTML_NS
        && !requires_text_break(element)
        && !matches!(
            element.local_name(),
            "area"
                | "base"
                | "br"
                | "col"
                | "colgroup"
                | "dl"
                | "embed"
                | "head"
                | "hr"
                | "html"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "ol"
                | "optgroup"
                | "option"
                | "param"
                | "select"
                | "source"
                | "table"
                | "tbody"
                | "template"
                | "textarea"
                | "tfoot"
                | "thead"
                | "tr"
                | "track"
                | "ul"
                | "wbr"
        )
}

fn valid_parent(runtime: &crate::native_bridge::PageScriptHost, node: DomHandle) -> bool {
    let dom = runtime.dom_host();
    let Some(container) = dom.node(node) else {
        return false;
    };
    let parent = if container.as_text().is_some() {
        dom.parent_node(node).and_then(|h| dom.node(h))
    } else {
        Some(container)
    };
    parent
        .and_then(|n| n.as_element())
        .is_some_and(allows_inline_editing_content)
}

pub(crate) fn enabled(scope: &mut v8::PinScope<'_, '_>, document: DomHandle) -> bool {
    target(scope, document).is_some()
}

pub(crate) fn insert(
    scope: &mut v8::PinScope<'_, '_>,
    document: DomHandle,
    source: &str,
) -> Option<()> {
    if source.is_empty() {
        return None;
    }
    let before = target(scope, document)?;
    let ptr = context_host_ptr_from_global_bridge(scope)?;
    let bounds = native_range_boundary_handles(scope, before.range)?;
    if !valid_parent(unsafe { &*ptr }, bounds.start.container) {
        return None;
    }
    if bounds.start.container != bounds.end.container || bounds.start.offset != bounds.end.offset {
        range_delete_contents(scope, before.range)?;
    }
    let InsertionTarget {
        selection,
        range,
        host,
    } = target(scope, document)?;
    let point = native_range_boundary_handles(scope, range)?.start;
    let runtime = unsafe { &mut *ptr };
    if host != before.host || !valid_parent(runtime, point.container) {
        return None;
    }
    let mut container = point.container;
    let mut offset = point.offset;
    if let Some(text) = runtime.character_data_utf16_units(container)
        && (offset == 0 || offset as usize == text.len())
    {
        let parent = runtime.dom_host().parent_node(container)?;
        offset = runtime.dom_host().child_index(parent, container)? as u32 + u32::from(offset > 0);
        container = parent;
    }
    let dom = runtime.dom_host_mut();
    let image = dom.create_element_without_attributes_for_document(
        document,
        "img".to_owned(),
        XHTML_NS.to_owned(),
        None,
    );
    dom.set_attribute(image, "src", source);
    let at = node_wrapper_from_handle(scope, container)?;
    let node = node_wrapper_from_handle(scope, image)?;
    range_insert_node_at_boundary(scope, range, at, offset, node)?;
    let dom = unsafe { &*ptr }.dom_host();
    let parent = dom.parent_node(image)?;
    if dom.dom().contenteditable_editing_host(parent) != Some(host) {
        return None;
    }
    let offset = dom.child_index(parent, image)? as u32 + 1;
    let caret = node_wrapper_from_handle(scope, parent)?;
    if !selection_set_collapsed(scope, selection, caret, offset) {
        return None;
    }
    selection_dispatch_change(scope);
    if let Some(event) = construct_input_event(scope, "input", TextEditInputType::None, None) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(())
}
