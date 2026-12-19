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
        node_owner_document_relevant_context,
    },
    util::node_wrapper_from_handle,
};

pub(crate) fn target(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<(DomHandle, DomHandle)> {
    let dom = runtime.dom_host();
    let (start, end) = runtime
        .document_selection_snapshot(document)?
        .ordered_in_dom(dom)?;
    let host = dom.dom().contenteditable_editing_host(start.container)?;
    if !runtime.document_is_fully_active(document)
        || dom.owner_document_handle(host) != Some(document)
        || dom.dom().contenteditable_editing_host(end.container) != Some(host)
        || dom.node(host)?.as_element()?.content_editable_state() != ContentEditableState::True
        || dom.is_inert_in_document(start.container)
        || dom.is_inert_in_document(end.container)
    {
        return None;
    }
    let block = |node| {
        let parent = if dom.node(node)?.as_text().is_some() {
            dom.parent_node(node)?
        } else {
            node
        };
        let el = dom.node(parent)?.as_element()?;
        (el.namespace() == XHTML_NS
            && matches!(
                el.local_name(),
                "div"
                    | "body"
                    | "section"
                    | "article"
                    | "aside"
                    | "blockquote"
                    | "main"
                    | "li"
                    | "dd"
                    | "td"
                    | "th"
                    | "header"
                    | "footer"
                    | "nav"
                    | "form"
                    | "figure"
                    | "figcaption"
            ))
        .then_some(parent)
    };
    let parent = block(start.container)?;
    if parent != block(end.container)? {
        return None;
    }
    // Do not drop protected nodes by selecting across unrelated descendants.
    if start.container != end.container {
        return None;
    }
    if start.container == parent
        && dom
            .child_handles(parent)
            .skip(start.offset as usize)
            .take((end.offset - start.offset) as usize)
            .any(|n| {
                !dom.node(n).is_some_and(|node| {
                    node.as_text().is_some() || node.is_html_element_named("br")
                })
            })
    {
        return None;
    }
    Some((host, parent))
}

pub(crate) fn insert(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut PageScriptHost,
    document: DomHandle,
) -> Option<()> {
    let (host, parent) = target(unsafe { &*ptr }, document)?;
    let realm = node_owner_document_relevant_context(scope, ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    if bounds.start.offset != bounds.end.offset {
        range_delete_contents(scope, range)?;
    }
    if target(unsafe { &*ptr }, document) != Some((host, parent)) {
        return None;
    }
    let point = native_range_boundary_handles(scope, range)?.start;
    let runtime = unsafe { &mut *ptr };
    let (at, offset) = if point.container != parent
        && (point.offset == 0
            || point.offset as usize == runtime.character_data_utf16_units(point.container)?.len())
    {
        (
            parent,
            runtime.dom_host().child_index(parent, point.container)? as u32
                + u32::from(point.offset > 0),
        )
    } else {
        (point.container, point.offset)
    };
    let rule = runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            document,
            "hr".to_owned(),
            XHTML_NS.to_owned(),
            None,
        );
    let container = node_wrapper_from_handle(scope, at)?;
    let child = node_wrapper_from_handle(scope, rule)?;
    range_insert_node_at_boundary(scope, range, container, offset, child)?;
    let dom = unsafe { &*ptr }.dom_host();
    let caret = dom.child_index(parent, rule)? as u32 + 1;
    let block = node_wrapper_from_handle(scope, parent)?;
    if !selection_set_collapsed(scope, selection, block, caret) {
        return None;
    }
    selection_dispatch_change(scope);
    if let Some(event) = construct_input_event(
        scope,
        "input",
        TextEditInputType::InsertHorizontalRule,
        None,
    ) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(())
}
