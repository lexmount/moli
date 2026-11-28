use super::deletion::{editing_block, is_editing_block_display};
use super::line_break::{allows_inline_editing_content, create_break, table};
use super::{create_editing_element, is_paragraph_or_heading, is_prohibited_paragraph_child};
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::element::{ComputedStyleRead, StyleMode, style_property_value};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot};

pub(super) fn blocks_to_join(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [SelectionBoundarySnapshot; 2],
) -> Option<[DomHandle; 2]> {
    let dom = runtime.dom_host();
    if table::enclosing_cell(dom, start.container) != table::enclosing_cell(dom, end.container) {
        return None;
    }
    let left = editing_block(runtime, host, start.container);
    let right = editing_block(runtime, host, end.container);
    (left != right && [left, right].into_iter().all(|block| can_join(dom, block)))
        .then_some([left, right])
}

pub(super) fn join_blocks(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [left, right]: [DomHandle; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if !is_editable(runtime, left) || !is_editable(runtime, right) {
        return Some(());
    }
    let reference = child_within(dom, left, right);
    let source_branch = child_within(dom, right, left);
    let nested = reference.is_some() || source_branch.is_some();
    let first = if let Some(branch) = source_branch {
        dom.next_sibling(branch)
    } else {
        dom.first_child(right)
    };
    let left_accepts_blocks = !dom.node(left).is_some_and(is_paragraph_or_heading);
    let mut separator = None;
    let mut children = Vec::new();
    for child in std::iter::successors(first, |&node| dom.next_sibling(node)) {
        if nested && dom.is_html_element_named(child, "br") {
            separator = Some(child);
            break;
        }
        if (nested && !is_inline(runtime, child))
            || (!left_accepts_blocks && dom.node(child).is_some_and(is_prohibited_paragraph_child))
        {
            break;
        }
        children.push(child);
    }
    let previous = if let Some(reference) = reference {
        dom.dom().previous_sibling(reference)
    } else {
        dom.dom().last_child(left)
    };
    let trailing_break =
        previous.filter(|&node| !children.is_empty() && dom.is_html_element_named(node, "br"));

    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let runtime = unsafe { &mut *runtime_ptr };
        if let Some(trailing_break) = trailing_break {
            runtime
                .remove_child_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    left,
                    trailing_break,
                )
                .then_some(())?;
        }
        if !children.is_empty() {
            let wrapper = inherited_color_wrapper(runtime, document, left, right);
            if let Some(wrapper) = wrapper {
                runtime
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        left,
                        wrapper,
                        reference,
                    )
                    .then_some(())?;
            }
            let destination = wrapper.unwrap_or(left);
            let reference = reference.filter(|_| wrapper.is_none());
            for child in children {
                let runtime = unsafe { &mut *runtime_ptr };
                if runtime.dom_host().parent_node(child) != Some(right)
                    || !is_editable(runtime, destination)
                {
                    return None;
                }
                runtime
                    .move_before_preserving_state_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        destination,
                        child,
                        reference,
                    )
                    .then_some(())?;
            }
        }
        if let Some(separator) = separator {
            let runtime = unsafe { &mut *runtime_ptr };
            if runtime.dom_host().parent_node(separator) == Some(right)
                && is_editable(runtime, right)
            {
                runtime
                    .remove_child_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        right,
                        separator,
                    )
                    .then_some(())?;
            }
        }
        // A retained outer block still separates the next line. If the entire
        // branch is gone, preserve that separation before following inline text.
        let mut empty = right;
        while empty != host && empty != left && source_branch.is_none() {
            let runtime = unsafe { &mut *runtime_ptr };
            let dom = runtime.dom_host();
            if dom.first_child(empty).is_some()
                || !can_remove_empty_block(dom, empty)
                || !is_editable(runtime, empty)
            {
                break;
            }
            let parent = dom.parent_node(empty)?;
            let next = dom.next_sibling(empty);
            if Some(empty) == reference && next.is_some_and(|node| is_inline(runtime, node)) {
                let line_break = create_break(runtime, document);
                runtime
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        parent,
                        line_break,
                        Some(empty),
                    )
                    .then_some(())?;
            }
            runtime
                .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, empty)
                .then_some(())?;
            empty = parent;
        }
        Some(())
    })
}

fn can_join(dom: &DomHost, node: DomHandle) -> bool {
    dom.node(node)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            allows_inline_editing_content(element)
                && !matches!(element.local_name(), "td" | "th" | "caption")
        })
}

fn can_remove_empty_block(dom: &DomHost, node: DomHandle) -> bool {
    can_join(dom, node)
        || ["ol", "ul", "dl"]
            .into_iter()
            .any(|name| dom.is_html_element_named(node, name))
}

pub(super) fn child_within(
    dom: &DomHost,
    ancestor: DomHandle,
    node: DomHandle,
) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .find(|&node| dom.parent_node(node) == Some(ancestor))
}

fn is_inline(runtime: &PageScriptHost, node: DomHandle) -> bool {
    !runtime.dom_host().node(node).is_some_and(Node::is_element)
        || ComputedStyleRead::new(runtime, node)
            .rendered_style_facts()
            .is_some_and(|style| !is_editing_block_display(style.display))
}

fn inherited_color_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    target: DomHandle,
    source: DomHandle,
) -> Option<DomHandle> {
    let color = style_property_value(runtime, source, StyleMode::Computed, "color");
    if color.is_empty()
        || color == style_property_value(runtime, target, StyleMode::Computed, "color")
    {
        return None;
    }
    let css_styling = runtime
        .dom_host()
        .node(document)
        .and_then(Node::as_document)
        .is_some_and(|document| document.css_styling_enabled());
    let (tag, name, value) = if !css_styling
        && let Some([red, green, blue, 255]) = moli_css_parse::parse_css_color_to_srgb_bytes(&color)
    {
        ("font", "color", format!("#{red:02x}{green:02x}{blue:02x}"))
    } else {
        ("span", "style", format!("color: {color};"))
    };
    let wrapper = create_editing_element(runtime, document, tag);
    runtime.dom_host_mut().set_attribute(wrapper, name, &value);
    Some(wrapper)
}
