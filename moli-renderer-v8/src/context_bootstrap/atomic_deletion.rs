use super::{
    range::{
        RangeBoundarySide, native_range_boundary_handles, new_range_for_document,
        set_range_boundary,
    },
    range_algorithms::range_delete_contents,
    selection::{
        selection_dispatch_change, selection_owner_document, selection_range,
        selection_set_collapsed,
    },
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::document::XHTML_NS,
    util::{context_host_ptr_from_global_bridge, node_wrapper_from_handle},
};

pub(crate) fn delete_neighbor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    backward: bool,
) -> Option<DomHandle> {
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let text = bounds.start.container;
    let offset = bounds.start.offset;
    if bounds.end.container != text || bounds.end.offset != offset {
        return None;
    }
    let ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let data = dom.node(text)?;
    data.as_text()?;
    if (backward && offset != 0)
        || (!backward && offset as usize != runtime.character_data_utf16_units(text)?.len())
    {
        return None;
    }
    let neighbor = if backward {
        data.prev_sibling()?
    } else {
        dom.next_sibling(text)?
    };
    let element = dom.node(neighbor)?.as_element()?;
    if element.namespace() != XHTML_NS
        || !matches!(element.local_name(), "progress" | "img" | "input")
    {
        return None;
    }
    let host = dom.dom().contenteditable_editing_host(text)?;
    let parent = dom.parent_node(text)?;
    if dom.is_inert_in_document(neighbor)
        || dom.dom().contenteditable_editing_host(parent) != Some(host)
    {
        return None;
    }
    let index = dom.child_index(parent, neighbor)? as u32;
    let left = dom
        .node(neighbor)?
        .prev_sibling()
        .filter(|n| dom.node(*n).is_some_and(|x| x.as_text().is_some()));
    let container = node_wrapper_from_handle(scope, parent)?;
    let doc = selection_owner_document(scope, selection)?;
    let deletion = new_range_for_document(scope, doc)?;
    set_range_boundary(scope, deletion, RangeBoundarySide::Start, container, index);
    set_range_boundary(
        scope,
        deletion,
        RangeBoundarySide::End,
        container,
        index + 1,
    );
    range_delete_contents(scope, deletion)?;
    // Removal callbacks can move the text. Do not follow it into another host.
    let runtime = unsafe { &*ptr };
    if runtime
        .dom_host()
        .dom()
        .contenteditable_editing_host(parent)
        != Some(host)
    {
        return Some(host);
    }
    let (node, caret) =
        if let Some(left) = left.filter(|n| runtime.dom_host().parent_node(*n) == Some(parent)) {
            (
                node_wrapper_from_handle(scope, left)?,
                runtime.character_data_utf16_units(left)?.len() as u32,
            )
        } else {
            (container, index)
        };
    if selection_set_collapsed(scope, selection, node, caret) {
        selection_dispatch_change(scope);
    }
    Some(host)
}
