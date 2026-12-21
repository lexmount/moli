use super::{
    range::{
        RangeBoundarySide, native_range_boundary_handles, new_range_for_document,
        set_range_boundary,
    },
    range_algorithms::range_delete_contents,
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
    selection_value_for_window,
};
use crate::{
    native_bridge::{
        PageScriptHost,
        document::XHTML_NS,
        element::{
            ComputedStyleRead, TextEditInputType, construct_input_event, dispatch_public_event,
        },
        node_runtime_and_handle_from_object,
    },
    style_engine::ComputedWhiteSpaceCollapseKind as WhiteSpace,
    util::{node_wrapper_from_handle, utf16_next_scalar_boundary, utf16_previous_scalar_boundary},
};

pub(crate) fn delete_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
    backward: bool,
) -> Option<bool> {
    let (_, doc) = node_runtime_and_handle_from_object(scope, document).ok()?;
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let text = bounds.start.container;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    if text != bounds.end.container
        || dom.node(text)?.as_text().is_none()
        || dom.next_sibling(text).is_some()
    {
        return None;
    }
    let host = dom.dom().contenteditable_editing_host(text)?;
    if dom.owner_document_handle(host) != Some(doc) || dom.is_inert_in_document(text) {
        return None;
    }
    let units = runtime.character_data_utf16_units(text)?;
    let mut from = bounds.start.offset as usize;
    let mut to = bounds.end.offset as usize;
    if from == to {
        if backward {
            from = utf16_previous_scalar_boundary(&units, to);
        } else {
            to = utf16_next_scalar_boundary(&units, from);
        }
    }
    if from == 0
        || from >= to
        || to != units.len()
        || !matches!(units[from - 1], 10 | 13)
        || units[from..].iter().any(|u| matches!(*u, 10 | 13))
    {
        return None;
    }
    let parent = dom.parent_node(text)?;
    let mut ancestor = parent;
    while ancestor != host {
        if dom.next_sibling(ancestor).is_some() {
            return None;
        }
        ancestor = dom.parent_node(ancestor)?;
    }
    let style = ComputedStyleRead::new(runtime, parent).rendered_style_facts()?;
    if !matches!(
        style.white_space_collapse,
        WhiteSpace::Preserve | WhiteSpace::PreserveBreaks | WhiteSpace::BreakSpaces
    ) {
        return None;
    }
    let node = node_wrapper_from_handle(scope, text)?;
    let deletion = new_range_for_document(scope, document)?;
    set_range_boundary(scope, deletion, RangeBoundarySide::Start, node, from as u32);
    set_range_boundary(scope, deletion, RangeBoundarySide::End, node, to as u32);
    if range_delete_contents(scope, deletion).is_none() {
        return Some(false);
    }
    let runtime = unsafe { &mut *ptr };
    let br = runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            doc,
            "br".to_owned(),
            XHTML_NS.to_owned(),
            None,
        );
    if !runtime.append_child(scope, ptr, parent, br) {
        return Some(false);
    }
    if selection_set_collapsed(scope, selection, node, from as u32) {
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
