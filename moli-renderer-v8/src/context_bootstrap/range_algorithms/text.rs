use super::ordering::point_order_handles;
use super::*;
use crate::native_bridge::document::XHTML_NS;
use crate::native_bridge::element::{
    StyleObservation, observable_sources_with_fragments, selection_text_style,
};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use crate::util::string_from_utf16_units_lossy;
use std::{cmp::Ordering, collections::HashSet};
use style::values::computed::UserSelect;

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
    // When both endpoints are in one text node, traversal starts below the
    // element that supplies white-space and user-select.
    let parent = runtime.dom_host().flat_tree_parent(root);
    let white_space = parent
        .and_then(|p| selection_text_style(&mut styles, p))
        .map(|style| style.white_space);
    let root_state = SelectionTextState {
        white_space,
        suppressed_by_user_select: !styles.allows_text_selection(parent, UserSelect::Auto),
        active_modal_dialog: selection_text_active_modal_dialog(runtime, document),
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
    white_space: Option<ComputedWhiteSpaceCollapseKind>,
    run_start: usize,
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
}

fn append_selection_rendered_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    bounds: RangeTextBounds,
    state: SelectionTextState,
    out: &mut SelectionText<'_>,
) -> Option<()> {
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
            let mut independent_run = false;
            let start = out.text.len();
            if let Some(element) = node.as_element() {
                let Some(style) = selection_text_style(&mut out.styles, handle) else {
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
                next_state.white_space = Some(style.white_space);
                if style.user_select == UserSelect::None
                    && !state.suppressed_by_user_select
                    && out.text.ends_with(' ')
                {
                    out.text.push(' ');
                }
                next_state.suppressed_by_user_select = match style.user_select {
                    UserSelect::None => true,
                    UserSelect::Text | UserSelect::All => false,
                    _ => state.suppressed_by_user_select,
                };
                // An atomic inline box collapses its own edge whitespace.
                // A button's label does too, even when flex or grid makes
                // the button a block. Don't insert a break before the label.
                independent_run = style.display == ComputedDisplayKind::InlineAtomic
                    || (element.is_html_element("button")
                        && style.display != ComputedDisplayKind::Contents);
                if independent_run {
                    next_state.run_start = start;
                }
                if matches!(
                    style.display,
                    ComputedDisplayKind::Block | ComputedDisplayKind::ListItem
                ) {
                    if !independent_run
                        && !out.text.is_empty()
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
            if (trailing_breaks != 0 || independent_run) && !out.text.is_empty() {
                let end =
                    point_order_handles(scope, handle, length, bounds.end, bounds.end_offset)?;
                if end != Ordering::Greater && out.text.len() > start {
                    out.trim_collapsible_tail();
                }
                if end == Ordering::Less
                    && trailing_breaks != 0
                    && (!independent_run
                        || out.text.len() > start
                        || (length != 0
                            && button_label_has_block_boundary(runtime, handle, &mut out.styles)))
                {
                    out.require_breaks(trailing_breaks);
                }
            }
        }
    }
    Some(())
}

// A block button with no selected label text can still end a line in a
// block container. Within an inline, collapsed text alone doesn't create
// that boundary, but a child box does.
fn button_label_has_block_boundary(
    runtime: &crate::native_bridge::PageScriptHost,
    handle: DomHandle,
    styles: &mut StyleObservation<'_>,
) -> bool {
    let parent = selection_text_flat_tree_parent(runtime, handle)
        .and_then(|parent| selection_text_style(styles, parent).map(|style| style.display));
    if matches!(
        parent,
        Some(ComputedDisplayKind::Block | ComputedDisplayKind::ListItem)
    ) {
        return true;
    }
    let dom = runtime.dom_host();
    dom.child_handles(handle).any(|child| {
        dom.node(child).is_some_and(|node| node.is_element())
            && selection_text_style(styles, child)
                .map(|style| style.display)
                .is_some_and(|display| display != ComputedDisplayKind::Contents)
    })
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
    if !rendered && !data.trim_ascii().is_empty() {
        return Some(());
    }
    let white_space = state
        .white_space
        .filter(|_| !state.in_visible_script_or_style);
    let preserve_spaces = matches!(
        white_space,
        Some(
            ComputedWhiteSpaceCollapseKind::Preserve | ComputedWhiteSpaceCollapseKind::BreakSpaces
        )
    );
    if data.is_empty() {
        // A text source after the end may consist only of collapsed indentation.
        // It cannot make a break visible at the end of the document.
        if preserve_spaces
            || !runtime
                .dom_host()
                .node(handle)?
                .data_value()?
                .trim_ascii()
                .is_empty()
        {
            out.flush_breaks();
        }
        return Some(());
    }
    let data = if !preserve_spaces && (out.text.len() == state.run_start || out.pending_breaks != 0)
    {
        data.trim_ascii_start()
    } else {
        &data
    };
    if data.is_empty() {
        return Some(());
    }
    out.flush_breaks();
    let before = out.text.len();
    if state.in_visible_script_or_style {
        append_collapsed_trimmed_text(&mut out.text, data);
    } else if preserve_spaces {
        out.text.push_str(data);
    } else {
        append_rendered_text_node(
            &mut out.text,
            data,
            white_space == Some(ComputedWhiteSpaceCollapseKind::PreserveBreaks),
        );
    }
    if out.text.len() > before {
        out.collapsible_tail = !preserve_spaces;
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
    selection_text_style(&mut StyleObservation::new(runtime), handle).is_none()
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

fn append_collapsed_trimmed_text(out: &mut String, text: &str) {
    let normalized = collapse_whitespace(text);
    if !normalized.is_empty() {
        out.push_str(&normalized);
    }
}

fn append_rendered_text_node(out: &mut String, text: &str, preserve_breaks: bool) {
    // Non-breaking spaces are text, including at the edges of a run.
    if text.trim_ascii().is_empty() {
        if preserve_breaks && text.contains('\n') {
            append_newline_collapsed(out);
        } else if !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
        return;
    }

    if text.starts_with(|ch: char| ch.is_ascii_whitespace())
        && !out.is_empty()
        && !out.ends_with([' ', '\n'])
    {
        out.push(' ');
    }
    out.push_str(&collapse_whitespace(text));
    let trailing = &text[text.trim_ascii_end().len()..];
    if !trailing.is_empty() && !trailing.contains('\n') {
        out.push(' ');
    }
}

fn collapse_whitespace(text: &str) -> String {
    let mut normalized = String::new();
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_ascii_whitespace() {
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
