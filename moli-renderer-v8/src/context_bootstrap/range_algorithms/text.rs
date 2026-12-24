use super::ordering::point_order_handles;
use super::*;
use crate::native_bridge::document::XHTML_NS;
use crate::native_bridge::element::{
    StyleMode, StyleObservation, observable_sources_with_fragments, selection_break_is_rendered,
    selection_text_display, style_property_value,
};
use crate::style_engine::ComputedDisplayKind;
use crate::util::string_from_utf16_units_lossy;
use std::{cmp::Ordering, collections::HashSet};

pub(in crate::context_bootstrap) fn range_string_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(boundaries) = native_range_boundary_handles(scope, range) {
        return range_string_contents_handle(
            scope,
            boundaries.start.container,
            boundaries.start.offset,
            boundaries.end.container,
            boundaries.end.offset,
        );
    }

    let start = range_boundary_container_object(scope, range, RangeBoundarySide::Start)?;
    let end = range_boundary_container_object(scope, range, RangeBoundarySide::End)?;
    let start_offset = range_boundary_offset(scope, range, RangeBoundarySide::Start) as u32;
    let end_offset = range_boundary_offset(scope, range, RangeBoundarySide::End) as u32;
    let start = node_handle_for_tree_op(scope, start)?;
    let end = node_handle_for_tree_op(scope, end)?;
    range_string_contents_handle(scope, start, start_offset, end, end_offset)
}

pub(in crate::context_bootstrap) fn range_selection_string_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let (start, start_offset, end, end_offset) =
        if let Some(boundaries) = native_range_boundary_handles(scope, range) {
            (
                boundaries.start.container,
                boundaries.start.offset,
                boundaries.end.container,
                boundaries.end.offset,
            )
        } else {
            let start = range_boundary_container_object(scope, range, RangeBoundarySide::Start)?;
            let end = range_boundary_container_object(scope, range, RangeBoundarySide::End)?;
            (
                node_handle_for_tree_op(scope, start)?,
                range_boundary_offset(scope, range, RangeBoundarySide::Start) as u32,
                node_handle_for_tree_op(scope, end)?,
                range_boundary_offset(scope, range, RangeBoundarySide::End) as u32,
            )
        };
    range_selection_string_contents_for_boundaries(
        scope,
        RangeBoundaryHandles {
            start: RangeBoundaryHandle {
                container: start,
                offset: start_offset,
            },
            end: RangeBoundaryHandle {
                container: end,
                offset: end_offset,
            },
        },
    )
}

pub(super) fn range_selection_string_contents_for_boundaries(
    scope: &mut v8::PinScope<'_, '_>,
    boundaries: RangeBoundaryHandles,
) -> Option<String> {
    let (start, start_offset, end, end_offset) = (
        boundaries.start.container,
        boundaries.start.offset,
        boundaries.end.container,
        boundaries.end.offset,
    );
    if start == end && start_offset == end_offset {
        return Some(String::new());
    }

    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &*host_ptr };
    let root = common_ancestor_handle(scope, start, end)?;
    let mut text_sources = Vec::new();
    collect_selection_text_sources(runtime, root, &mut text_sources);
    let document = runtime.layout_document_for_source(start)?;
    let mut styles = StyleObservation::new(runtime);
    let rendered_text_sources =
        match observable_sources_with_fragments(&mut styles, document, &text_sources) {
            Ok(rendered) => rendered,
            Err(moli_layout::LayoutError::NoLayoutSnapshot) => return Some(String::new()),
            Err(error) => {
                let message = format!("Layout failed while serializing Selection: {error}");
                if let Some(message) = crate::util::v8_string(scope, &message) {
                    let exception = v8::Exception::error(scope, message);
                    scope.throw_exception(exception);
                }
                return None;
            }
        };
    let root_state = SelectionTextState {
        active_modal_dialog: selection_text_active_modal_dialog(runtime, document),
        suppressed_by_user_select: inherited_user_select_none(
            runtime,
            runtime.dom_host().flat_tree_parent(root),
        ),
        ..Default::default()
    };
    let mut out = SelectionText {
        styles,
        rendered_text_sources,
        text: String::new(),
        pending_breaks: 0,
        collapsible_tail: false,
    };
    append_selection_rendered_text(
        scope,
        runtime,
        root,
        RangeTextBounds {
            start,
            start_offset,
            end,
            end_offset,
        },
        root_state,
        &mut out,
    )?;
    Some(out.text)
}

fn collect_selection_text_sources(
    runtime: &crate::native_bridge::PageScriptHost,
    root: DomHandle,
    out: &mut Vec<DomHandle>,
) {
    if runtime
        .dom_host()
        .node(root)
        .is_some_and(|node| matches!(node.node_type(), NodeType::Text | NodeType::CDataSection))
    {
        out.push(root);
    }
    for child in runtime.dom_host().child_handles(root) {
        collect_selection_text_sources(runtime, child, out);
    }
}

fn range_string_contents_handle(
    scope: &mut v8::PinScope<'_, '_>,
    start: DomHandle,
    start_offset: u32,
    end: DomHandle,
    end_offset: u32,
) -> Option<String> {
    if start == end {
        let node_type = node_type_for_handle(scope, start)?;
        return match node_type {
            NodeType::Text | NodeType::CDataSection => {
                slice_character_data_handle(scope, start, start_offset, end_offset)
            }
            NodeType::Comment | NodeType::ProcessingInstruction => Some(String::new()),
            _ => {
                let mut out = String::new();
                for child in child_handles_between_offsets(scope, start, start_offset, end_offset)?
                {
                    append_text_content_handle(scope, child, &mut out)?;
                }
                Some(out)
            }
        };
    }

    let mut out = String::new();
    for handle in text_nodes_in_tree_order_between(scope, start, end) {
        let data = character_data_string_handle(scope, handle)?;
        let slice = if handle == start {
            range_slice_utf16_string(
                &data,
                start_offset as usize,
                character_data_utf16_units_handle(scope, handle)?.len(),
            )
        } else if handle == end {
            range_slice_utf16_string(&data, 0, end_offset as usize)
        } else {
            data
        };
        out.push_str(&slice);
    }
    Some(out)
}

fn append_text_content_handle(
    scope: &mut v8::PinScope<'_, '_>,
    node: DomHandle,
    out: &mut String,
) -> Option<()> {
    match node_type_for_handle(scope, node)? {
        NodeType::Text | NodeType::CDataSection => {
            out.push_str(&character_data_string_handle(scope, node)?);
        }
        NodeType::Comment | NodeType::ProcessingInstruction => {}
        _ => {
            let length = range_node_length_handle(scope, node)?;
            for child in child_handles_between_offsets(scope, node, 0, length)? {
                append_text_content_handle(scope, child, out)?;
            }
        }
    }
    Some(())
}

#[derive(Clone, Copy, Default)]
struct SelectionTextState {
    active_modal_dialog: Option<DomHandle>,
    suppressed_by_user_select: bool,
    in_visible_script_or_style: bool,
}

#[derive(Clone, Copy)]
struct RangeTextBounds {
    start: DomHandle,
    start_offset: u32,
    end: DomHandle,
    end_offset: u32,
}

struct SelectionText<'a> {
    styles: StyleObservation<'a>,
    rendered_text_sources: HashSet<DomHandle>,
    text: String,
    pending_breaks: u8,
    collapsible_tail: bool,
}

impl SelectionText<'_> {
    // Adjacent and nested blocks share a boundary. A separator needs visible
    // text on both sides, even if the second run is just outside the range.
    fn require_breaks(&mut self, count: u8) {
        self.pending_breaks = self.pending_breaks.max(count);
    }

    fn trim_collapsible_tail(&mut self) {
        if self.collapsible_tail {
            self.text.truncate(self.text.trim_end_matches(' ').len());
        }
    }

    fn flush_breaks(&mut self) {
        if self.pending_breaks == 0 {
            return;
        }
        self.trim_collapsible_tail();
        append_newline_collapsed(&mut self.text);
        if self.pending_breaks == 2 {
            append_newline_allowing_double(&mut self.text);
        }
        self.pending_breaks = 0;
    }

    // Each selected BR contributes its own newline, even at either edge.
    // Flush any preceding block boundary before appending the explicit break.
    fn push_line_break(&mut self) {
        self.flush_breaks();
        self.trim_collapsible_tail();
        self.text.push('\n');
        self.collapsible_tail = false;
    }
}

fn append_selection_rendered_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    bounds: RangeTextBounds,
    mut state: SelectionTextState,
    out: &mut SelectionText<'_>,
) -> Option<()> {
    // The DOM walk determines range order, but skips the slot and its ancestors.
    if let Some(slot) = runtime.dom_host().assigned_slot_for_node(handle) {
        state.suppressed_by_user_select = inherited_user_select_none(runtime, Some(slot));
    }
    let node_type = node_type_for_handle(scope, handle)?;
    match node_type {
        NodeType::Text | NodeType::CDataSection => {
            append_selected_character_data(scope, handle, bounds, state, out)?;
        }
        NodeType::Comment | NodeType::ProcessingInstruction | NodeType::DocumentType => {}
        _ => {
            let Some(node) = runtime.dom_host().node(handle) else {
                return Some(());
            };
            let mut next_state = state;
            let mut trailing_breaks = 0;
            if let Some(element) = node.as_element() {
                let Some(display) = selection_text_display(&mut out.styles, handle) else {
                    return Some(());
                };
                if selection_text_element_is_inert(runtime, handle)
                    && !state.active_modal_dialog.is_some_and(|dialog| {
                        selection_text_descendant_or_self(runtime, dialog, handle)
                    })
                {
                    return Some(());
                }
                if element.is_html_element("head")
                    || element.is_html_element("noscript")
                    || element.is_html_element("template")
                {
                    return Some(());
                }
                let is_script_or_style =
                    element.is_html_element("script") || element.is_inline_style_element();
                next_state.in_visible_script_or_style = is_script_or_style;
                let user_select = selection_text_user_select_value(runtime, handle);
                if user_select.as_deref() == Some("none")
                    && !state.suppressed_by_user_select
                    && out.text.ends_with(' ')
                {
                    out.text.push(' ');
                }
                next_state.suppressed_by_user_select = match user_select.as_deref() {
                    Some("none") => true,
                    Some("text" | "all") => false,
                    _ => state.suppressed_by_user_select,
                };
                if element.is_html_element("br") {
                    // The break starts at (br, 0). A range ending there
                    // excludes it, while a range starting there includes it.
                    if display != ComputedDisplayKind::Contents
                        && !next_state.suppressed_by_user_select
                        && point_order_handles(scope, handle, 0, bounds.start, bounds.start_offset)?
                            != Ordering::Less
                        && point_order_handles(scope, handle, 0, bounds.end, bounds.end_offset)?
                            == Ordering::Less
                        && !selection_text_is_inert(runtime, handle, state)
                        && selection_break_is_rendered(&mut out.styles, handle)
                    {
                        out.push_line_break();
                    }
                    return Some(());
                }
                if matches!(
                    display,
                    ComputedDisplayKind::Block | ComputedDisplayKind::ListItem
                ) {
                    if !out.text.is_empty()
                        && point_order_handles(scope, handle, 0, bounds.end, bounds.end_offset)?
                            != Ordering::Greater
                    {
                        out.require_breaks(1);
                    }
                    trailing_breaks = if element.is_html_element("p") { 2 } else { 1 };
                }
            }
            let length = range_node_length_handle(scope, handle)?;
            for child in child_handles_between_offsets(scope, handle, 0, length)? {
                append_selection_rendered_text(scope, runtime, child, bounds, next_state, out)?;
            }
            // Ending inside the last text node and ending after its block
            // select the same characters, but only the latter crosses the break.
            if trailing_breaks != 0
                && !out.text.is_empty()
                && point_order_handles(scope, handle, length, bounds.end, bounds.end_offset)?
                    == Ordering::Less
            {
                out.require_breaks(trailing_breaks);
            }
        }
    }
    Some(())
}

fn append_selected_character_data(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
    bounds: RangeTextBounds,
    state: SelectionTextState,
    out: &mut SelectionText<'_>,
) -> Option<()> {
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let runtime = unsafe { &*host_ptr };
    if state.suppressed_by_user_select || selection_text_is_inert(runtime, handle, state) {
        return Some(());
    }
    let data = selected_character_data_slice(scope, handle, bounds)?;
    let rendered = out.rendered_text_sources.contains(&handle);
    if data.is_empty() && (out.pending_breaks == 0 || !rendered) {
        return Some(());
    }
    if !rendered && !data.chars().all(char::is_whitespace) {
        return Some(());
    }
    let preserve_spaces = !state.in_visible_script_or_style
        && runtime
            .dom_host()
            .parent_node(handle)
            .is_some_and(|parent| {
                matches!(
                    style_property_value(runtime, parent, StyleMode::Computed, "white-space")
                        .as_str(),
                    "pre" | "pre-wrap" | "break-spaces"
                )
            });
    if data.is_empty() {
        // A text source after the end may consist only of collapsed indentation.
        // It cannot make a break visible at the end of the document.
        if preserve_spaces
            || !character_data_string_handle(scope, handle)?
                .trim_ascii()
                .is_empty()
        {
            out.flush_breaks();
        }
        return Some(());
    }
    if !preserve_spaces
        && (out.text.is_empty() || out.pending_breaks != 0)
        && data.bytes().all(|byte| byte.is_ascii_whitespace())
    {
        return Some(());
    }
    out.flush_breaks();
    out.collapsible_tail = !preserve_spaces;
    if state.in_visible_script_or_style {
        append_collapsed_trimmed_text(&mut out.text, &data);
    } else if preserve_spaces {
        out.text.push_str(&data);
    } else {
        append_rendered_text_node(&mut out.text, &data);
    }
    Some(())
}

fn selected_character_data_slice(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
    bounds: RangeTextBounds,
) -> Option<String> {
    let len = character_data_utf16_units_handle(scope, handle)?.len() as u32;
    if point_order_handles(scope, handle, 0, bounds.end, bounds.end_offset)? != Ordering::Less {
        return Some(String::new());
    }
    if point_order_handles(scope, handle, len, bounds.start, bounds.start_offset)?
        != Ordering::Greater
    {
        return Some(String::new());
    }
    let start = if handle == bounds.start {
        bounds.start_offset.min(len)
    } else {
        0
    };
    let end = if handle == bounds.end {
        bounds.end_offset.min(len)
    } else {
        len
    };
    if start >= end {
        return Some(String::new());
    }
    slice_character_data_handle(scope, handle, start, end)
}

#[cfg(feature = "devtools")]
pub(crate) fn selection_text_element_is_hidden(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
) -> bool {
    selection_text_display(&mut StyleObservation::new(runtime), handle).is_none()
}

fn selection_text_element_is_inert(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .is_some_and(|element| {
            element.namespace() == XHTML_NS && element.attribute("inert").is_some()
        })
}

fn selection_text_has_inert_ancestor(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    modal_escape_root: Option<DomHandle>,
) -> bool {
    let mut current = Some(handle);
    while let Some(handle) = current {
        if selection_text_element_is_inert(runtime, handle) {
            return true;
        }
        if Some(handle) == modal_escape_root {
            return false;
        }
        current = selection_text_flat_tree_parent(runtime, handle);
    }
    false
}

fn selection_text_active_modal_dialog(
    runtime: &crate::native_bridge::PageScriptHost,
    document: DomHandle,
) -> Option<DomHandle> {
    runtime
        .dom_host()
        .active_modal_dialog_for_document(document)
}

fn selection_text_is_inert(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    state: SelectionTextState,
) -> bool {
    let modal_escape_root = match state.active_modal_dialog {
        Some(dialog) if selection_text_descendant_or_self(runtime, handle, dialog) => Some(dialog),
        Some(_) => return true,
        None => None,
    };
    selection_text_has_inert_ancestor(runtime, handle, modal_escape_root)
}

fn selection_text_descendant_or_self(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    ancestor: DomHandle,
) -> bool {
    let mut current = Some(handle);
    while let Some(handle) = current {
        if handle == ancestor {
            return true;
        }
        current = selection_text_flat_tree_parent(runtime, handle);
    }
    false
}

fn selection_text_flat_tree_parent(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    let parent = runtime.dom_host().composed_parent(handle)?;
    if runtime.dom_host().is_shadow_root(parent) {
        return runtime.dom_host().shadow_root_host(parent);
    }
    Some(parent)
}

// At the common ancestor and at slot assignments, resolve auto through
// the flat-tree parents outside the range walk. A nearer text/all wins.
fn inherited_user_select_none(
    runtime: &crate::native_bridge::PageScriptHost,
    parent: Option<DomHandle>,
) -> bool {
    let dom = runtime.dom_host();
    std::iter::successors(parent, |&node| dom.flat_tree_parent(node))
        .filter(|&node| dom.element(node).is_some())
        .find_map(|node| selection_text_user_select_value(runtime, node))
        .as_deref()
        == Some("none")
}

fn selection_text_user_select_value(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
) -> Option<String> {
    let value = inline_css_property_value(runtime, handle, "user-select")
        .or_else(|| inline_css_property_value(runtime, handle, "-webkit-user-select"))
        .unwrap_or_else(|| {
            style_property_value(runtime, handle, StyleMode::Computed, "user-select")
        });
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some("none".to_owned()),
        "text" => Some("text".to_owned()),
        "all" => Some("all".to_owned()),
        _ => None,
    }
}

fn inline_css_property_value(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    property: &str,
) -> Option<String> {
    let style = runtime
        .dom_host()
        .node(handle)
        .and_then(|node| node.as_element())
        .and_then(|element| element.attribute("style"))?;
    crate::css_style::css_declaration_list_property_value(style, property)
}

fn append_collapsed_trimmed_text(out: &mut String, text: &str) {
    let normalized = collapse_whitespace(text).trim().to_owned();
    if !normalized.is_empty() {
        out.push_str(&normalized);
    }
}

fn append_rendered_text_node(out: &mut String, text: &str) {
    if text.chars().all(char::is_whitespace) {
        if text.contains('\n') {
            append_newline_collapsed(out);
        } else if !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
        return;
    }

    let first_non_ws = text.find(|ch: char| !ch.is_whitespace()).unwrap_or(0);
    let last_non_ws = text
        .rfind(|ch: char| !ch.is_whitespace())
        .map(|index| index + text[index..].chars().next().unwrap().len_utf8())
        .unwrap_or(text.len());
    let leading = &text[..first_non_ws];
    let trailing = &text[last_non_ws..];
    let body = collapse_whitespace(&text[first_non_ws..last_non_ws]);

    if leading.chars().any(char::is_whitespace) && !out.is_empty() && !out.ends_with([' ', '\n']) {
        out.push(' ');
    }
    out.push_str(&body);
    if trailing.chars().any(char::is_whitespace) && !trailing.contains('\n') {
        out.push(' ');
    }
}

fn collapse_whitespace(text: &str) -> String {
    let mut normalized = String::new();
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !normalized.is_empty() {
            normalized.push(' ');
        }
        pending_space = false;
        normalized.push(ch);
    }
    normalized
}

fn append_newline_collapsed(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

fn append_newline_allowing_double(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if out.ends_with("\n\n") {
        return;
    }
    out.push('\n');
}

fn slice_character_data_handle(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
    start: u32,
    end: u32,
) -> Option<String> {
    let data = character_data_string_handle(scope, handle)?;
    Some(range_slice_utf16_string(
        &data,
        start as usize,
        end as usize,
    ))
}

fn character_data_string_handle(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
) -> Option<String> {
    let units = character_data_utf16_units_handle(scope, handle)?;
    Some(string_from_utf16_units_lossy(&units))
}

fn text_nodes_in_tree_order_between(
    scope: &mut v8::PinScope<'_, '_>,
    start: DomHandle,
    end: DomHandle,
) -> Vec<DomHandle> {
    let mut out = Vec::new();
    let mut current = Some(start);
    while let Some(handle) = current {
        if matches!(
            node_type_for_handle(scope, handle),
            Some(NodeType::Text | NodeType::CDataSection)
        ) {
            out.push(handle);
        }
        if handle == end {
            break;
        }
        current = next_node_in_tree_order(scope, handle);
    }
    out
}

fn next_node_in_tree_order(
    scope: &mut v8::PinScope<'_, '_>,
    handle: DomHandle,
) -> Option<DomHandle> {
    if let Some(first_child) = child_handle_at_offset_optional(scope, handle, 0)? {
        return Some(first_child);
    }

    let mut current = handle;
    loop {
        if let Some(next_sibling) = next_sibling_handle(scope, current) {
            return Some(next_sibling);
        }
        current = parent_handle(scope, current)?;
    }
}
