use super::super::bookmarks::{move_children_preserving_ranges, split_bookmarked_element};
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
    HiddenTail(DomHandle),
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
    let mut hidden_tail = None;
    let mut next = Some(first);
    while let Some(node) = next {
        let current = dom.node(node)?;
        if current.is_element() {
            let style = ComputedStyleRead::new(runtime, node).rendered_style_facts()?;
            if is_editing_block_display(style.display) {
                return (node != first).then_some(LineEnd::BeforeBlock(node));
            }
            if !is_inline_container(style.display) {
                next = following(node);
                continue;
            }
            if dom.is_html_element_named(node, "br") {
                return (is_editable(runtime, node) && has_tail(node))
                    .then_some(LineEnd::Break(node));
            }
            // A join stops after the last visible run. Invisible inline
            // content between two visible runs still moves with the line.
            if style.visibility_visible {
                hidden_tail = None;
            } else {
                hidden_tail.get_or_insert(node);
            }
        }
        if is_text(runtime, node) {
            if hidden_tail.is_some()
                && let Some(parent) = dom.parent_node(node)
                && !ignorable_line_edge(dom, node, white_space(runtime, parent))
                && ComputedStyleRead::new(runtime, parent)
                    .rendered_style_facts()?
                    .visibility_visible
            {
                hidden_tail = None;
            }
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
            next = Some(child);
            continue;
        }
        next = following(node);
    }
    hidden_tail
        .filter(|&node| node != first)
        .map(LineEnd::HiddenTail)
}

// Keep the original ancestors (including their IDs) around the hidden
// content. Split off only the visible prefix, retaining its formatting.
fn expose_hidden_tail(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    right: DomHandle,
    mut tail: DomHandle,
) -> Option<DomHandle> {
    loop {
        let runtime = unsafe { &mut *runtime_ptr };
        let dom = runtime.dom_host();
        let wrapper = dom.parent_node(tail)?;
        if wrapper == right {
            return Some(tail);
        }
        let prefix: Vec<_> = dom
            .child_handles(wrapper)
            .take_while(|&child| child != tail)
            .collect();
        if !prefix.is_empty() {
            let parent = dom.parent_node(wrapper)?;
            let element = dom.element(wrapper)?;
            let destination = if element.is_html_element("span")
                && element
                    .attributes()
                    .iter()
                    .all(|attr| attr.namespace().is_empty() && attr.local_name() == "id")
            {
                (parent, Some(wrapper))
            } else {
                let clone = runtime.clone_node(scope, runtime_ptr, wrapper, false)?;
                runtime
                    .dom_host_mut()
                    .remove_attribute_ns(clone, None, "id");
                runtime
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        parent,
                        clone,
                        Some(wrapper),
                    )
                    .then_some(())?;
                (clone, None)
            };
            move_children_preserving_ranges(
                scope,
                runtime_ptr,
                wrapper,
                destination,
                &prefix,
                false,
            )?;
        }
        tail = wrapper;
    }
}

impl LineEnd {
    // Expose the first retained child without flattening inline formatting.
    // At a hard break the original wrappers move with the first line.
    // A hidden suffix keeps its original wrappers in place instead.
    pub(super) fn split(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        right: DomHandle,
    ) -> Option<DomHandle> {
        let runtime = unsafe { &mut *runtime_ptr };
        let mut point = match self {
            Self::HiddenTail(node) => return expose_hidden_tail(scope, runtime_ptr, right, node),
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
