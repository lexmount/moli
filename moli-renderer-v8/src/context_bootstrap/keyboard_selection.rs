use super::{
    range::new_range_for_document,
    selection::{
        boundary_order, selection_anchor_node, selection_anchor_offset, selection_dispatch_change,
        selection_focus_node, selection_focus_offset, selection_owner_document,
        selection_set_collapsed, selection_store,
    },
    selection_value_for_window,
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost, callback_value_dom_handle,
        element::{construct_simple_event_for_target, dispatch_public_event},
        node_owner_document_relevant_context,
    },
    util::node_wrapper_from_handle,
};

pub(crate) fn move_horizontal(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut PageScriptHost,
    host: DomHandle,
    forward: bool,
    extend: bool,
    step: fn(&str, u32, bool) -> u32,
) -> Option<()> {
    let realm = node_owner_document_relevant_context(scope, ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let doc = dom.owner_document_handle(host)?;
    let snapshot = runtime.document_selection_snapshot(doc)?;
    let (start, end) = snapshot.ordered_in_dom(dom)?;
    if dom.dom().contenteditable_editing_host(start.container) != Some(host)
        || dom.dom().contenteditable_editing_host(end.container) != Some(host)
    {
        return None;
    }
    if !extend && start != end {
        let edge = if forward { end } else { start };
        let node = node_wrapper_from_handle(scope, edge.container)?;
        if selection_set_collapsed(scope, selection, node, edge.offset) {
            selection_dispatch_change(scope);
        }
        return Some(());
    }
    let focus = selection_focus_node(scope, selection)?;
    let node = callback_value_dom_handle(scope, focus.into())?;
    dom.node(node)?.as_text()?;
    let text = runtime.character_data_utf16_units(node)?;
    let offset = selection_focus_offset(scope, selection);
    let next = step(&String::from_utf16_lossy(&text), offset, forward);
    if offset == next {
        return None;
    }
    if !extend {
        if selection_set_collapsed(scope, selection, focus, next) {
            selection_dispatch_change(scope);
        }
        return Some(());
    }
    if start == end {
        let event =
            construct_simple_event_for_target(scope, ptr, node, "selectstart", true, true, false)?;
        if !dispatch_public_event(scope, ptr, node, event).allows_default() {
            return Some(());
        }
        let runtime = unsafe { &*ptr };
        if runtime.document_selection_snapshot(doc) != Some(snapshot)
            || runtime.dom_host().dom().contenteditable_editing_host(node) != Some(host)
            || runtime.character_data_utf16_units(node).as_deref() != Some(&text)
        {
            return Some(());
        }
    }
    let anchor = selection_anchor_node(scope, selection)?;
    let base = selection_anchor_offset(scope, selection);
    let document = selection_owner_document(scope, selection)?;
    let range = new_range_for_document(scope, document)?;
    let direction = match boundary_order(scope, anchor, base, focus, next) {
        std::cmp::Ordering::Less => "forward",
        std::cmp::Ordering::Greater => "backward",
        std::cmp::Ordering::Equal => "none",
    };
    selection_store(
        scope, selection, range, anchor, base, focus, next, direction,
    );
    selection_dispatch_change(scope);
    Some(())
}
