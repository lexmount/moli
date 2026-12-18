use super::super::bookmarks::split_bookmarked_element;
use super::super::deletion::{ignorable_line_edge, is_editing_block_display};
use super::super::line_break::{is_inline_container, preserves_newlines, white_space};
use super::super::{
    adjacent_child, boundary_of_node, is_inline_formatting, is_text, link, replace_text_span,
};
use super::child_within;
use crate::document_runtime::DomHandle;
use crate::native_bridge::PageScriptHost;
use crate::native_bridge::element::ComputedStyleRead;

#[derive(Clone, Copy)]
pub(in super::super) enum LineEnd {
    BeforeBlock(DomHandle),
    Break(DomHandle),
    Newline {
        text: DomHandle,
        start: u32,
        end: u32,
    },
}

pub(in super::super) fn first_line_end(
    runtime: &PageScriptHost,
    [left, right]: [DomHandle; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<LineEnd> {
    let dom = runtime.dom_host();
    // When the left paragraph is nested in the right block, only its
    // following siblings belong to the incoming line.
    let first = match child_within(dom, right, left) {
        Some(branch) => dom.next_sibling(branch)?,
        None => dom.first_child(right)?,
    };
    let following = |node| {
        std::iter::successors(Some(node), |&n| dom.parent_node(n))
            .take_while(|&n| n != right)
            .find_map(|n| dom.next_sibling(n))
    };
    let has_tail = |node| {
        std::iter::successors(following(node), |&n| following(n)).any(|n| {
            dom.parent_node(n)
                .is_some_and(|parent| !ignorable_line_edge(dom, n, white_space(runtime, parent)))
        })
    };
    let mut node = first;
    loop {
        let current = dom.node(node)?;
        if current.is_element() {
            let display = ComputedStyleRead::new(runtime, node)
                .rendered_style_facts()?
                .display;
            if is_editing_block_display(display) {
                return (node != first).then_some(LineEnd::BeforeBlock(node));
            }
            if !is_inline_container(display) {
                node = following(node)?;
                continue;
            }
            if dom.is_html_element_named(node, "br") {
                return (is_editable(runtime, node) && has_tail(node))
                    .then_some(LineEnd::Break(node));
            }
        }
        if is_text(runtime, node) {
            let data = current.character_data_value()?;
            if data.as_str_lossy().contains(['\r', '\n'])
                && preserves_newlines(runtime, dom.parent_node(node)?)
                && is_editable(runtime, node)
            {
                let units = data.utf16_units();
                let start = units.iter().position(|&u| matches!(u, 0x0a | 0x0d))?;
                let end = start
                    + 1
                    + usize::from(units[start] == 0x0d && units.get(start + 1) == Some(&0x0a));
                if end == units.len() && !has_tail(node) {
                    return None;
                }
                if start == 0 && end == units.len() {
                    return Some(LineEnd::Break(node));
                }
                return Some(LineEnd::Newline {
                    text: node,
                    start: start as u32,
                    end: end as u32,
                });
            }
        } else if (is_inline_formatting(current) || link::is_editing_link(current))
            && is_editable(runtime, node)
            && let Some(child) = dom.first_child(node)
        {
            node = child;
            continue;
        }
        node = following(node)?;
    }
}

impl LineEnd {
    // Expose the first retained child without flattening inline formatting.
    // The original wrappers move with the first line. Only their suffixes
    // need clones, and those must not duplicate IDs.
    pub(super) fn split(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        right: DomHandle,
    ) -> Option<DomHandle> {
        let runtime = unsafe { &mut *runtime_ptr };
        let mut point = match self {
            Self::BeforeBlock(block) => boundary_of_node(runtime.dom_host(), block, false)?,
            Self::Break(mut node) => {
                // Formatting around just the separator belongs to neither line.
                let dom = runtime.dom_host();
                while dom.parent_node(node)? != right
                    && dom.previous_sibling(node).is_none()
                    && dom.next_sibling(node).is_none()
                {
                    node = dom.parent_node(node)?;
                }
                let before = boundary_of_node(dom, node, false)?;
                runtime
                    .remove_child_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        before.container,
                        node,
                    )
                    .then_some(())?;
                before
            }
            Self::Newline { text, start, end } => {
                replace_text_span(scope, runtime_ptr, text, start..end, &[])?;
                let runtime = unsafe { &mut *runtime_ptr };
                let units = runtime.character_data_utf16_units(text)?;
                if start != 0 && (start as usize) < units.len() {
                    runtime.split_text(scope, runtime_ptr, text, start as usize, &units)?;
                }
                boundary_of_node(runtime.dom_host(), text, start != 0)?
            }
        };
        while point.container != right {
            point = split_bookmarked_element(scope, runtime_ptr, point, &mut [])?;
        }
        adjacent_child(unsafe { &*runtime_ptr }.dom_host(), point, true)
    }
}
