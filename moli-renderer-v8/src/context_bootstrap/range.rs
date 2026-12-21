use super::*;
pub(super) use crate::native_bridge::RangeBoundarySide;

mod exceptions;
mod object;
mod static_storage;
mod validation;

pub(super) use exceptions::throw_named_dom_exception;
pub(super) use moli_webapi::static_range::{
    StaticRangeInitMembers, initialize_static_range_object,
};
pub(super) use object::{
    RANGE_WRAPPER_INTERNAL_FIELD_COUNT, RangeBoundaryHandle, RangeBoundaryHandles,
    current_document_object, initialize_range_object, live_range_from_static_range,
    native_range_boundary_handles, native_range_boundary_point, new_range_for_document,
    range_attribute_document, range_boundary_container_object, range_boundary_offset,
    range_in_current_world, range_is_collapsed, range_native_record_handle, set_range_boundary,
    static_range_snapshot,
};
pub(super) use validation::{
    child_index, range_node_length, range_node_parent, range_node_type,
    range_validate_boundary_point,
};

/// Prefer the text immediately after a child boundary, then the end of
/// the preceding text. DOM character offsets count UTF-16 code units.
pub(crate) fn text_insertion_target_at_range_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, u32)> {
    let start = native_range_boundary_handles(scope, range)?.start;
    let host = unsafe { &*crate::util::context_host_ptr_from_global_bridge(scope)? };
    let dom = host.dom_host();
    let is_text = |node| dom.node(node).is_some_and(|node| node.as_text().is_some());
    let (target, offset) = if is_text(start.container) {
        (start.container, start.offset)
    } else {
        let next = dom
            .child_handles(start.container)
            .nth(start.offset as usize);
        if let Some(text) = next.filter(|&node| is_text(node)) {
            (text, 0)
        } else {
            let previous = match next {
                Some(node) => dom.previous_sibling(node)?,
                None => dom.last_child(start.container)?,
            };
            dom.node(previous)?.as_text()?;
            (
                previous,
                u32::try_from(host.character_data_utf16_units(previous)?.len()).ok()?,
            )
        }
    };
    Some((
        crate::util::node_wrapper_from_handle(scope, target)?,
        offset,
    ))
}
