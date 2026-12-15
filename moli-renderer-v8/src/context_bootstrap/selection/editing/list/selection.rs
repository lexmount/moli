use super::super::block_selection::{
    block_limit, extend_to_block, is_inline_node, node_edges, ordered_selection, visible_content,
};
use super::super::deletion::block_edge_boundary;
use super::super::indentation::is_indentation_element;
use super::super::whitespace::is_collapsed_whitespace;
use super::super::{
    RangeBoundarySide, adjacent_child, boundary_order, lift_editing_boundary, text_boundary,
};
use super::{EditingListKind, EditingListState};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};

pub(super) fn list_selection(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[Boundary; 2]> {
    let [start, end] = ordered_selection(runtime, document)?;
    // A range ending at the first caret of the next paragraph doesn't
    // select that paragraph. Move the end before expanding to whole items
    // so the list state, mutation and restored selection agree.
    if start != end
        && end.offset == 0
        && let Some(previous) = preceding_line_end(runtime, host, end, is_editable)
        && boundary_order(runtime.dom_host(), start, previous)?.is_le()
    {
        return Some([start, previous]);
    }
    Some([start, end])
}

fn preceding_line_end(
    runtime: &PageScriptHost,
    host: DomHandle,
    end: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let limit = block_limit(dom, host, end.container)?;
    let mut edge = lift_editing_boundary(dom, limit, end, false);
    let next = adjacent_child(dom, edge, true)?;
    if is_inline_node(runtime, next)
        || !visible_content(runtime, next, dom.node(next)?)
        || !is_editable(runtime, next)
    {
        return None;
    }
    let mut previous = adjacent_child(dom, edge, false)?;
    while is_collapsed_whitespace(runtime, edge.container, dom.node(previous)?) {
        edge.offset -= 1;
        previous = dom.previous_sibling(previous)?;
    }
    if !is_inline_node(runtime, previous) {
        edge = block_edge_boundary(runtime, previous, false, is_editable).unwrap_or(edge);
    }
    if let Some((container, offset)) =
        text_boundary(dom, edge.container, edge.offset, RangeBoundarySide::End)
        && is_editable(runtime, container)
    {
        return Some(Boundary { container, offset });
    }
    Some(edge)
}

pub(super) fn selected_list_nodes(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Vec<DomHandle>> {
    let dom = runtime.dom_host();
    let start = extend_to_block(runtime, host, start, false)?;
    let end = extend_to_block(runtime, host, end, true)?;
    let mut nodes = Vec::new();
    if !boundary_order(dom, start, end)?.is_lt() {
        return Some(nodes);
    }
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        let (before, after) = node_edges(dom, handle)?;
        if !boundary_order(dom, before, end)?.is_lt() {
            break;
        }
        if !boundary_order(dom, start, after)?.is_lt() {
            continue;
        }
        let node = dom.node(handle)?;
        if !visible_content(runtime, handle, node) {
            continue;
        }
        let contained =
            boundary_order(dom, start, before)?.is_le() && boundary_order(dom, after, end)?.is_le();
        let editable = is_editable(runtime, handle);
        // An immutable inline object can move with a selected line as a unit.
        // Never descend into it or restyle it.
        if contained
            && !keeps_block_contents(dom, node)
            && (editable
                || is_inline_node(runtime, handle) && is_editable(runtime, before.container))
        {
            nodes.push(handle);
        } else if editable {
            pending.extend(dom.child_handles_reversed(handle));
        }
    }
    Some(nodes)
}

pub(super) fn list_state(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
    nodes: &[DomHandle],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> EditingListState {
    let dom = runtime.dom_host();
    let mut state = EditingListState::default();
    for &node in nodes.iter().filter(|&&node| is_editable(runtime, node)) {
        let nearest = std::iter::successors(Some(node), |&node| dom.parent_node(node))
            .take_while(|&node| node != host)
            .find_map(|node| EditingListKind::at(dom, node));
        state.record(nearest);
        for kind in [EditingListKind::Ordered, EditingListKind::Unordered] {
            for list in dom.elements_by_tag_name_ns(node, Some(XHTML_NS), kind.tag_name(), false) {
                if !is_editable(runtime, list) {
                    continue;
                }
                // Extending the range to whole items can cover a sublist
                // even when the selection stays in the enclosing item's text.
                let selected = node_edges(dom, list).is_some_and(|(before, after)| {
                    boundary_order(dom, start, after).is_some_and(|order| order.is_lt())
                        && boundary_order(dom, before, end).is_some_and(|order| order.is_lt())
                });
                state.record_sublist(kind, selected);
            }
        }
    }
    state
}

pub(super) fn list_item_for_content(
    dom: &DomHost,
    host: DomHandle,
    node: DomHandle,
) -> Option<DomHandle> {
    let mut current = node;
    while current != host {
        if EditingListKind::at(dom, current).is_some() {
            return None;
        }
        let parent = dom.parent_node(current)?;
        if dom.is_html_element_named(current, "li") {
            return (current != node && EditingListKind::at(dom, parent).is_some())
                .then_some(current);
        }
        current = parent;
    }
    None
}

fn keeps_block_contents(dom: &DomHost, node: &Node) -> bool {
    // Extending a selection across the entire list can also include its
    // wrapping div. The wrapper does not add a plain paragraph to the list.
    if node.is_html_element_named("div")
        && let Some(child) = node.first_child()
        && node.last_child() == Some(child)
        && EditingListKind::at(dom, child).is_some()
    {
        return true;
    }
    if is_indentation_element(node) {
        return true;
    }
    node.namespace() == Some(XHTML_NS)
        && matches!(
            node.local_name(),
            Some(
                "colgroup"
                    | "dl"
                    | "dt"
                    | "dd"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "tr"
                    | "td"
                    | "th"
                    | "caption"
            )
        )
}
