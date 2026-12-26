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
    if bounds.start.container == bounds.end.container
        && bounds.start.offset == bounds.end.offset
        && let Some(offset) = padded_rule_start(
            host,
            editing_host,
            bounds.start.container,
            bounds.start.offset,
            backward,
        )
    {
        let node = range_boundary_container_object(scope, range, RangeBoundarySide::Start)?;
        let document = selection_owner_document(scope, selection)?;
        let deletion = new_range_for_document(scope, document)?;
        set_range_boundary(scope, deletion, RangeBoundarySide::Start, node, offset);
        set_range_boundary(scope, deletion, RangeBoundarySide::End, node, offset + 2);
        return delete_selection_range(scope, selection, deletion);
    }
    if bounds.start.container != bounds.end.container || bounds.start.offset != bounds.end.offset {
        return delete_selection_range(scope, selection, range);
    }

    // At a caret delete one scalar, without exposing an expanded selection.
    dom.node(bounds.start.container)?.as_text()?;
    let units = host.character_data_utf16_units(bounds.start.container)?;
    let caret = utf16_scalar_boundary_at_or_after(&units, bounds.start.offset as usize);
    let (start, end) = if backward {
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

fn padded_rule_start(
    runtime: &crate::native_bridge::PageScriptHost,
    host: DomHandle,
    parent: DomHandle,
    offset: u32,
    backward: bool,
) -> Option<u32> {
    use crate::native_bridge::element::ComputedStyleRead;
    use crate::style_engine::ComputedDisplayKind;
    let start = if backward {
        offset.checked_sub(2)?
    } else {
        offset
    };
    let dom = runtime.dom_host();
    let br = dom.nth_child(parent, start as usize)?;
    let hr = dom.next_sibling(br)?;
    if !dom.is_html_element_named(br, "br")
        || !dom.is_html_element_named(hr, "hr")
        || dom.node(br)?.as_element()?.has_attributes()
    {
        return None;
    }
    // A break at the start of a line is its own line, not padding for the rule.
    let previous = dom.node(dom.previous_sibling(br)?)?;
    previous.as_text()?;
    if previous.data_value()?.trim().is_empty() {
        return None;
    }
    for (node, display) in [
        (br, ComputedDisplayKind::Inline),
        (hr, ComputedDisplayKind::Block),
    ] {
        if dom.is_inert_in_document(node)
            || dom.dom().contenteditable_editing_host(node) != Some(host)
        {
            return None;
        }
        let style = ComputedStyleRead::new(runtime, node).rendered_style_facts()?;
        if !style.visibility_visible || style.hides_contents || style.display != display {
            return None;
        }
    }
    Some(start)
}
