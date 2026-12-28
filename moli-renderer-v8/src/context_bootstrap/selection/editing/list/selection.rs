use super::super::line_break::is_inline_container;
use super::super::{boundary_order, editing_boundary_length, lift_editing_boundary};
use super::{EditingListKind, EditingListState};
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Node, NodeType};
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};
use crate::style_engine::ComputedDisplayKind;

pub(super) fn ordered_selection(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Option<[Boundary; 2]> {
    let snapshot = runtime.document_editing_selection(document)?;
    let order = boundary_order(runtime.dom_host(), snapshot.start, snapshot.end)?;
    Some(if order.is_gt() {
        [snapshot.end, snapshot.start]
    } else {
        [snapshot.start, snapshot.end]
    })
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
            && !keeps_block_contents(node)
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

fn extend_to_block(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut point: Boundary,
    after: bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let limit = std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
        .find(|&handle| handle == host || dom.node(handle).is_some_and(is_editing_block_limit))?;
    if let Some(item) = std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
        .take_while(|&node| node != limit)
        .find(|&node| dom.is_html_element_named(node, "li"))
    {
        let (before, end) = node_edges(dom, item)?;
        if EditingListKind::at(dom, before.container).is_some() {
            point = if after { end } else { before };
        }
    }
    let mut first = true;
    loop {
        let node = dom.node(point.container)?;
        let length = editing_boundary_length(dom, node, point.container) as u32;
        let edge = if after { length } else { 0 };
        if (point.container == limit && point.offset == edge)
            || at_block_boundary(runtime, point, after)
            || (!first && at_block_boundary(runtime, point, !after))
        {
            break;
        }
        if point.offset == edge {
            let (before, end) = node_edges(dom, point.container)?;
            point = if after { end } else { before };
        } else if node.data_value().is_some() {
            point.offset = edge;
        } else if after {
            point.offset += 1;
        } else {
            point.offset -= 1;
        }
        first = false;
    }
    Some(lift_editing_boundary(dom, limit, point, after))
}

pub(super) fn is_table_row_container(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(node.local_name(), Some("thead" | "tbody" | "tfoot" | "tr"))
}

fn is_editing_block_limit(node: &Node) -> bool {
    is_table_row_container(node)
        || (node.namespace() == Some(XHTML_NS)
            && matches!(node.local_name(), Some("td" | "th" | "caption")))
        || node
            .as_element()
            .is_some_and(|element| element.content_editable_state() == ContentEditableState::True)
}

fn at_block_boundary(runtime: &PageScriptHost, point: Boundary, after: bool) -> bool {
    let dom = runtime.dom_host();
    let index = if after {
        Some(point.offset)
    } else {
        point.offset.checked_sub(1)
    };
    let Some(child) =
        index.and_then(|index| dom.child_handles(point.container).nth(index as usize))
    else {
        return false;
    };
    dom.node(child).is_some_and(|node| {
        node.is_element()
            && visible_content(runtime, child, node)
            && (!is_inline_node(runtime, child) || (!after && node.is_html_element_named("br")))
    })
}

pub(super) fn node_edges(dom: &DomHost, node: DomHandle) -> Option<(Boundary, Boundary)> {
    let container = dom.parent_node(node)?;
    let offset = dom.child_index(container, node)? as u32;
    Some((
        Boundary { container, offset },
        Boundary {
            container,
            offset: offset + 1,
        },
    ))
}

pub(super) fn is_inline_node(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let dom = runtime.dom_host();
    dom.node(handle).is_some_and(|node| {
        matches!(node.node_type(), NodeType::Text | NodeType::CDataSection)
            || (node.is_element()
                && ComputedStyleRead::new(runtime, handle)
                    .rendered_style_facts()
                    .is_some_and(|style| is_inline_container(style.display)))
    })
}

fn visible_content(runtime: &PageScriptHost, handle: DomHandle, node: &Node) -> bool {
    match node.node_type() {
        NodeType::Text | NodeType::CDataSection => node
            .data_value()
            .map(crate::dom::native::DomStringValue::from)
            .is_some_and(|data| !data.utf16_units().is_empty()),
        NodeType::Element => ComputedStyleRead::new(runtime, handle)
            .rendered_style_facts()
            .is_none_or(|style| style.display != ComputedDisplayKind::None),
        _ => false,
    }
}

fn keeps_block_contents(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(
            node.local_name(),
            Some(
                "blockquote"
                    | "colgroup"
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
