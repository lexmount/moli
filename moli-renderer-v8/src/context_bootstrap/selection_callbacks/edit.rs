use super::*;
use crate::context_bootstrap::range::{native_range_boundary_handles, set_range_boundary};
use crate::document_runtime::DomHandle;
use crate::util::{
    utf16_next_scalar_boundary, utf16_previous_scalar_boundary, utf16_scalar_boundary_at_or_after,
};
use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Selection.modify")]
struct SelectionModifyArgs {
    #[webidl(default = "")]
    action: String,
    #[webidl(default = "")]
    direction: String,
    #[webidl(default = "")]
    granularity: String,
}

pub(in crate::context_bootstrap) fn selection_delete_from_document_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let selection = instance.target();
    let Some(range) = selection_range(scope, selection) else {
        return;
    };
    if range_is_collapsed(scope, range) {
        return;
    }
    let _ = delete_selection_range(scope, selection, range);
}

/// Read the live native range after beforeinput. Page code may have moved
/// the selection or replaced the public Selection and Range methods.
pub(crate) fn delete_editing_host_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    editing_host: DomHandle,
    backward: bool,
) -> Option<()> {
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let host = unsafe { &*context_host_ptr_from_global_bridge(scope)? };
    let dom = host.dom_host().dom();
    if dom.contenteditable_editing_host(bounds.start.container) != Some(editing_host)
        || dom.contenteditable_editing_host(bounds.end.container) != Some(editing_host)
    {
        return None;
    }
    if bounds.start.container != bounds.end.container || bounds.start.offset != bounds.end.offset {
        return delete_selection_range(scope, selection, range);
    }

    // Do not expose a temporary expanded selection while resolving a caret edit.
    dom.node(bounds.start.container)?.as_text()?;
    let units = host.character_data_utf16_units(bounds.start.container)?;
    let caret = utf16_scalar_boundary_at_or_after(&units, bounds.start.offset as usize);
    let preserved_break = pre_line_break_span(&units, caret, backward).filter(|_| {
        use crate::native_bridge::element::{StyleMode, style_property_value};
        dom.parent_node(bounds.start.container)
            .is_some_and(|parent| {
                style_property_value(host, parent, StyleMode::Computed, "white-space-collapse")
                    == "preserve-breaks"
            })
    });
    let (start, end) = if let Some(span) = preserved_break {
        span
    } else if backward {
        (utf16_previous_scalar_boundary(&units, caret), caret)
    } else {
        (caret, utf16_next_scalar_boundary(&units, caret))
    };
    if start == end {
        return None;
    }
    let node = range_boundary_container_object(scope, range, RangeBoundarySide::Start)?;
    let document = selection_owner_document(scope, selection)?;
    let deletion = new_range_for_document(scope, document)?;
    set_range_boundary(
        scope,
        deletion,
        RangeBoundarySide::Start,
        node,
        start as u32,
    );
    set_range_boundary(scope, deletion, RangeBoundarySide::End, node, end as u32);
    delete_selection_range(scope, selection, deletion)
}

// The spaces adjacent to a preserved newline in pre-line do not
// occupy a separate caret position. Keep the range in UTF-16 units.
fn pre_line_break_span(units: &[u16], caret: usize, backward: bool) -> Option<(usize, usize)> {
    let space = |u: &u16| matches!(*u, 0x09 | 0x20);
    let mut at = caret;
    if backward {
        while at > 0 && space(&units[at - 1]) {
            at -= 1;
        }
        at = at.checked_sub(1)?;
    } else {
        while units.get(at).is_some_and(space) {
            at += 1;
        }
    }
    let (mut start, mut end) = match *units.get(at)? {
        0x0d => (at, at + 1 + usize::from(units.get(at + 1) == Some(&0x0a))),
        0x0a if at > 0 && units[at - 1] == 0x0d => (at - 1, at + 1),
        0x0a => (at, at + 1),
        _ => return None,
    };
    while start > 0 && space(&units[start - 1]) {
        start -= 1;
    }
    while units.get(end).is_some_and(space) {
        end += 1;
    }
    Some((start, end))
}

fn delete_selection_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    range: v8::Local<'s, v8::Object>,
) -> Option<()> {
    range_delete_contents(scope, range)?;
    let container = range_boundary_container_object(scope, range, RangeBoundarySide::Start)?;
    let offset = range_boundary_offset(scope, range, RangeBoundarySide::Start) as u32;
    selection_store(
        scope, selection, range, container, offset, container, offset, "none",
    );
    selection_dispatch_change(scope);
    Some(())
}

pub(in crate::context_bootstrap) fn selection_modify_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let selection = instance.target();
    let Some(mut parsed) = webidl::parse_args::<SelectionModifyArgs>(scope, &args) else {
        return;
    };
    parsed.action.make_ascii_lowercase();
    parsed.direction.make_ascii_lowercase();
    parsed.granularity.make_ascii_lowercase();
    // An unknown granularity must not fall through to sibling traversal.
    if !matches!(
        parsed.granularity.as_str(),
        "character"
            | "word"
            | "sentence"
            | "line"
            | "paragraph"
            | "lineboundary"
            | "sentenceboundary"
            | "paragraphboundary"
            | "documentboundary"
    ) {
        return;
    }
    match parsed.action.as_str() {
        "move" => {
            let Some(focus_node) = selection_focus_node(scope, selection) else {
                return;
            };
            let focus_offset = selection_focus_offset(scope, selection);
            let Some((next_node, next_offset)) = selection_modify_target(
                scope,
                focus_node,
                focus_offset,
                &parsed.direction,
                &parsed.granularity,
            ) else {
                return;
            };
            if selection_set_collapsed(scope, selection, next_node, next_offset) {
                selection_dispatch_change(scope);
            }
        }
        "extend" => {
            let Some(anchor_node) = selection_anchor_node(scope, selection) else {
                return;
            };
            let anchor_offset = selection_anchor_offset(scope, selection);
            let Some(focus_node) = selection_focus_node(scope, selection) else {
                return;
            };
            let focus_offset = selection_focus_offset(scope, selection);
            let Some((next_focus_node, next_focus_offset)) = selection_modify_target(
                scope,
                focus_node,
                focus_offset,
                &parsed.direction,
                &parsed.granularity,
            ) else {
                return;
            };
            let Some(document) = node_owner_document_or_self(scope, anchor_node) else {
                return;
            };
            let Some(range) = new_range_for_document(scope, document) else {
                return;
            };
            let direction = match boundary_order(
                scope,
                anchor_node,
                anchor_offset,
                next_focus_node,
                next_focus_offset,
            ) {
                std::cmp::Ordering::Less => "forward",
                std::cmp::Ordering::Greater => "backward",
                std::cmp::Ordering::Equal => "none",
            };
            selection_store(
                scope,
                selection,
                range,
                anchor_node,
                anchor_offset,
                next_focus_node,
                next_focus_offset,
                direction,
            );
            selection_dispatch_change(scope);
        }
        _ => {}
    }
}
