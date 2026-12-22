use super::range::{
    RangeBoundarySide, child_index, new_range_for_document, range_boundary_container_object,
    range_boundary_offset, range_is_collapsed, range_node_length, range_validate_boundary_point,
};
use super::range_algorithms::range_delete_contents;
use super::selection::{
    boundary_order, selection_anchor_node, selection_anchor_offset, selection_clear,
    selection_composed_boundary_order, selection_composed_end_node, selection_composed_end_offset,
    selection_composed_start_node, selection_composed_start_offset, selection_direction,
    selection_dispatch_change, selection_focus_node, selection_focus_offset, selection_has_range,
    selection_is_collapsed_internal, selection_owner_document, selection_range,
    selection_range_belongs_to_document, selection_set_collapsed, selection_spans_dom_roots,
    selection_store, selection_store_with_composed_boundaries,
};
use super::selection_modify::selection_modify_target;
use super::*;

mod accessors;
mod collapse;
mod edit;
mod ranges;

pub(super) use accessors::selection_attribute_getter_callback;
pub(crate) use collapse::{collapse_selection_to, select_all_children};
pub(super) use collapse::{
    selection_collapse_callback, selection_collapse_to_end_callback,
    selection_collapse_to_start_callback, selection_extend_callback,
    selection_select_all_children_callback, selection_set_base_and_extent_callback,
    selection_set_position_callback,
};
pub(crate) use edit::delete_editing_host_selection;
pub(super) use edit::{selection_delete_from_document_callback, selection_modify_callback};
pub(super) use ranges::{
    selection_add_range_callback, selection_contains_node_callback,
    selection_get_composed_ranges_callback, selection_get_range_at_callback,
    selection_remove_all_ranges_callback, selection_remove_range_callback,
};

pub(crate) struct EditingHostRange<'s> {
    pub(crate) range: v8::Local<'s, v8::Object>,
    pub(crate) text: Option<(v8::Local<'s, v8::Object>, u32, u32)>,
}

/// Use ordered endpoints from the live Range even for backward selections.
pub(crate) fn editing_host_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    selection: v8::Local<'s, v8::Object>,
) -> Option<EditingHostRange<'s>> {
    let target = crate::native_bridge::callback_value_dom_handle(scope, target.into())?;
    let range = selection_range(scope, selection)?;
    let bounds = super::range::native_range_boundary_handles(scope, range)?;
    let host = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    let dom = host.dom_host().dom();
    let start = bounds.start.container;
    let end = bounds.end.container;
    if !dom.contains(target, start) || !dom.contains(target, end) {
        return None;
    }
    let text = if start == end && dom.node(start)?.as_text().is_some() {
        Some((
            crate::util::node_wrapper_from_handle(scope, start)?,
            bounds.start.offset,
            bounds.end.offset,
        ))
    } else {
        None
    };
    Some(EditingHostRange { range, text })
}
