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
    selection_value_for_window,
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        element::{
            TextEditInputType, construct_input_event, dispatch_beforeinput, dispatch_public_event,
        },
        node_owner_document_relevant_context,
    },
    util::node_wrapper_from_handle,
};

pub(crate) fn delete_word(
    scope: &mut v8::PinScope<'_, '_>,
    ptr: *mut PageScriptHost,
    host: DomHandle,
    forward: bool,
    boundary: fn(&str, u32, bool) -> u32,
) -> Option<bool> {
    let realm = node_owner_document_relevant_context(scope, ptr, host)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let text = bounds.start.container;
    let offset = bounds.start.offset;
    if bounds.end.container != text || bounds.end.offset != offset {
        return None;
    }
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let doc = dom.owner_document_handle(host)?;
    let snapshot = runtime.document_selection_snapshot(doc)?;
    if dom.dom().contenteditable_editing_host(text) != Some(host) || dom.is_inert_in_document(text)
    {
        return None;
    }
    dom.node(text)?.as_text()?;
    let units = runtime.character_data_utf16_units(text)?;
    let edge = boundary(&String::from_utf16_lossy(&units), offset, forward);
    if offset == edge {
        return None;
    }
    let kind = if forward {
        TextEditInputType::DeleteWordForward
    } else {
        TextEditInputType::DeleteWordBackward
    };
    let document = selection_owner_document(scope, selection)?;
    let deletion = new_range_for_document(scope, document)?;
    let node = node_wrapper_from_handle(scope, text)?;
    let start = offset.min(edge);
    set_range_boundary(scope, deletion, RangeBoundarySide::Start, node, start);
    set_range_boundary(
        scope,
        deletion,
        RangeBoundarySide::End,
        node,
        offset.max(edge),
    );
    if !dispatch_beforeinput(scope, ptr, host, kind, None) {
        return Some(false);
    }
    let runtime = unsafe { &*ptr };
    if runtime.document_selection_snapshot(doc) != Some(snapshot)
        || runtime.dom_host().dom().contenteditable_editing_host(text) != Some(host)
        || runtime.character_data_utf16_units(text).as_deref() != Some(&units)
        || !runtime.document_is_fully_active(doc)
    {
        return Some(false);
    }
    if range_delete_contents(scope, deletion).is_none() {
        return Some(false);
    }
    if selection_set_collapsed(scope, selection, node, start) {
        selection_dispatch_change(scope);
    }
    if let Some(event) = construct_input_event(scope, "input", kind, None) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(true)
}
