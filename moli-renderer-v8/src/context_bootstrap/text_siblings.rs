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
    native_bridge::element::{TextEditInputType, construct_input_event, dispatch_public_event},
    util::{
        context_host_ptr_from_global_bridge, node_wrapper_from_handle, utf16_next_scalar_boundary,
        utf16_previous_scalar_boundary,
    },
};

pub(crate) fn delete_across_boundary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    backward: bool,
) -> Option<bool> {
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let current = bounds.start.container;
    let offset = bounds.start.offset;
    if bounds.end.container != current || bounds.end.offset != offset {
        return None;
    }
    let ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    dom.node(current)?.as_text()?;
    let host = dom.dom().contenteditable_editing_host(current)?;
    if dom.is_inert_in_document(current)
        || (backward && offset != 0)
        || (!backward && offset as usize != runtime.character_data_utf16_units(current)?.len())
    {
        return None;
    }
    let mut neighbor = current;
    let units = loop {
        neighbor = if backward {
            dom.node(neighbor)?.prev_sibling()?
        } else {
            dom.next_sibling(neighbor)?
        };
        dom.node(neighbor)?.as_text()?;
        let units = runtime.character_data_utf16_units(neighbor)?;
        if !units.is_empty() {
            break units;
        }
    };
    // A single deletion spanning both text nodes also removes the intervening
    // empty Text siblings, without a normalize() that would absorb live nodes.
    let (left, start, right, end) = if backward {
        (
            neighbor,
            utf16_previous_scalar_boundary(&units, units.len()) as u32,
            current,
            0,
        )
    } else {
        (
            current,
            offset,
            neighbor,
            utf16_next_scalar_boundary(&units, 0) as u32,
        )
    };
    let previous = node_wrapper_from_handle(scope, left)?;
    let next = node_wrapper_from_handle(scope, right)?;
    let doc = selection_owner_document(scope, selection)?;
    let deletion = new_range_for_document(scope, doc)?;
    set_range_boundary(scope, deletion, RangeBoundarySide::Start, previous, start);
    set_range_boundary(scope, deletion, RangeBoundarySide::End, next, end);
    if range_delete_contents(scope, deletion).is_none() {
        return Some(false);
    }
    if selection_set_collapsed(scope, selection, previous, start) {
        selection_dispatch_change(scope);
    }
    let kind = if backward {
        TextEditInputType::DeleteContentBackward
    } else {
        TextEditInputType::DeleteContentForward
    };
    if let Some(event) = construct_input_event(scope, "input", kind, None) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(true)
}
