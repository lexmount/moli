use super::{
    range::{RangeBoundarySide, native_range_boundary_handles, set_range_boundary},
    range_algorithms::range_delete_contents,
    selection::{selection_dispatch_change, selection_range, selection_set_collapsed},
};
use crate::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        document::XHTML_NS,
        element::{
            ComputedStyleRead, TextEditInputType, construct_input_event, dispatch_public_event,
        },
    },
    style_engine::ComputedDisplayKind,
    util::node_wrapper_from_handle,
};
use style::Zero;

fn inline_has_no_box_content(style: ComputedStyleRead<'_>, display: ComputedDisplayKind) -> bool {
    if !matches!(
        display,
        ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
    ) {
        return false;
    }
    let Some((values, before, after)) = style.into_element_computed_values() else {
        return false;
    };
    if [before, after]
        .into_iter()
        .flatten()
        .any(|values| !values.clone_display().is_none() && values.clone_content().is_items())
    {
        return false;
    }
    if display == ComputedDisplayKind::Contents {
        return true;
    }
    let padding = values.get_padding();
    let margin = values.get_margin();
    let border = values.get_border();
    !values.clone_content().is_items()
        && [
            &padding.padding_top,
            &padding.padding_right,
            &padding.padding_bottom,
            &padding.padding_left,
        ]
        .into_iter()
        .all(|padding| padding.0.is_zero())
        && [
            &margin.margin_top,
            &margin.margin_right,
            &margin.margin_bottom,
            &margin.margin_left,
        ]
        .into_iter()
        .all(|margin| margin.is_zero() || margin.is_auto())
        && [
            (&border.border_top_width, border.border_top_style),
            (&border.border_right_width, border.border_right_style),
            (&border.border_bottom_width, border.border_bottom_style),
            (&border.border_left_width, border.border_left_style),
        ]
        .into_iter()
        .all(|(width, style)| width.0 == Default::default() || style.none_or_hidden())
}

fn plain_inline(runtime: &PageScriptHost, node: DomHandle) -> bool {
    let dom = runtime.dom_host();
    let Some(element) = dom.node(node).and_then(|n| n.as_element()) else {
        return false;
    };
    if element.namespace() != XHTML_NS
        || !element.attributes().is_empty()
        || !matches!(
            element.local_name(),
            "span" | "abbr" | "bdi" | "cite" | "data" | "time" | "samp"
        )
        || dom.shadow_root_handle(node).is_some()
    {
        return false;
    }
    let style = ComputedStyleRead::new(runtime, node);
    style.rendered_style_facts().is_some_and(|facts| {
        facts.visibility_visible
            && !facts.hides_contents
            && inline_has_no_box_content(style, facts.display)
    })
}

pub(crate) fn delete_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ptr: *mut PageScriptHost,
    selection: v8::Local<'s, v8::Object>,
    command: &str,
) -> Option<()> {
    let range = selection_range(scope, selection)?;
    let bounds = native_range_boundary_handles(scope, range)?;
    let runtime = unsafe { &*ptr };
    let dom = runtime.dom_host();
    let text = bounds.start.container;
    let host = dom.dom().contenteditable_editing_host(text)?;
    if dom.is_inert_in_document(text)
        || text != bounds.end.container
        || bounds.start.offset != 0
        || bounds.end.offset == 0
        || dom.node(text)?.as_text().is_none()
        || bounds.end.offset as usize != runtime.character_data_utf16_units(text)?.len()
    {
        return None;
    }
    let mut unit = text;
    let mut parent = dom.parent_node(unit)?;
    while parent != host
        && dom.first_child(parent) == Some(unit)
        && dom.next_sibling(unit).is_none()
        && plain_inline(runtime, parent)
    {
        unit = parent;
        parent = dom.parent_node(unit)?;
    }
    if unit == text {
        return None;
    }
    let index = dom.child_index(parent, unit)?;
    let preceding = dom.nth_child(parent, index.checked_sub(1)?)?;
    let following = dom.next_sibling(unit)?;
    dom.node(preceding)?.as_text()?;
    dom.node(following)?.as_text()?;
    let owner = node_wrapper_from_handle(scope, parent)?;
    let index = u32::try_from(index).ok()?;
    set_range_boundary(scope, range, RangeBoundarySide::Start, owner, index);
    set_range_boundary(scope, range, RangeBoundarySide::End, owner, index + 1);
    range_delete_contents(scope, range)?;
    let runtime = unsafe { &*ptr };
    if runtime.dom_host().parent_node(preceding) != Some(parent) {
        return Some(());
    }
    let offset = runtime.character_data_utf16_units(preceding)?.len() as u32;
    let caret = node_wrapper_from_handle(scope, preceding)?;
    if selection_set_collapsed(scope, selection, caret, offset) {
        selection_dispatch_change(scope);
    }
    let kind = if command == "forwarddelete" {
        TextEditInputType::DeleteContentForward
    } else {
        TextEditInputType::DeleteContentBackward
    };
    if let Some(event) = construct_input_event(scope, "input", kind, None) {
        let _ = dispatch_public_event(scope, ptr, host, event);
    }
    Some(())
}
