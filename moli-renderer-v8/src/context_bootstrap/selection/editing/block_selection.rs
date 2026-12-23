use super::line_break::is_inline_container;
use super::{boundary_order, editing_boundary_length, lift_editing_boundary};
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

pub(super) fn block_bounds(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
) -> Option<[Boundary; 2]> {
    Some([
        extend_to_block(runtime, host, start, false)?,
        extend_to_block(runtime, host, end, true)?,
    ])
}

pub(super) fn block_bounds_including_table_groups(
    runtime: &PageScriptHost,
    host: DomHandle,
    selection: [Boundary; 2],
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let mut bounds = block_bounds(runtime, host, selection)?;
    for (point, (original, after)) in bounds
        .iter_mut()
        .zip(selection.into_iter().zip([false, true]))
    {
        // A range spanning an entire row group can cover the entire table.
        // A caret inside a cell remains limited to that cell.
        if dom
            .node(original.container)
            .is_some_and(is_table_row_container)
        {
            *point = lift_editing_boundary(dom, host, *point, after);
        }
    }
    Some(bounds)
}

pub(super) fn outward_boundary(
    dom: &DomHost,
    host: DomHandle,
    point: Boundary,
    end: bool,
) -> Boundary {
    // Include fully selected wrappers and exclude siblings that merely touch
    // the selection.
    let inward_edge = lift_editing_boundary(dom, host, point, !end);
    if inward_edge != point {
        inward_edge
    } else {
        lift_editing_boundary(dom, host, point, end)
    }
}

pub(super) fn selection_overlap(
    dom: &DomHost,
    handle: DomHandle,
    [start, end]: [Boundary; 2],
) -> Option<Option<[Option<Boundary>; 2]>> {
    let (before, after) = node_edges(dom, handle)?;
    if !boundary_order(dom, before, end)?.is_lt() || !boundary_order(dom, start, after)?.is_lt() {
        return Some(None);
    }
    Some(Some([
        boundary_order(dom, start, before)?.is_gt().then_some(start),
        boundary_order(dom, after, end)?.is_gt().then_some(end),
    ]))
}

pub(super) fn block_limit(dom: &DomHost, host: DomHandle, node: DomHandle) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .find(|&handle| handle == host || dom.node(handle).is_some_and(is_editing_block_limit))
}

pub(super) fn extend_to_block(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut point: Boundary,
    after: bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let limit = block_limit(dom, host, point.container)?;
    if let Some(item) = std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
        .take_while(|&node| node != limit)
        .find(|&node| dom.is_html_element_named(node, "li"))
    {
        let (before, end) = node_edges(dom, item)?;
        if dom.is_html_element_named(before.container, "ol")
            || dom.is_html_element_named(before.container, "ul")
        {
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
        } else if node.character_data_value().is_some() {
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
        || is_block_content_container(node)
        || node
            .as_element()
            .is_some_and(|element| element.content_editable_state() == ContentEditableState::True)
}

// A block command may include all the contents of these elements, but
// extending a selection to include the container would move or remove it.
pub(super) fn is_block_content_container(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(node.local_name(), Some("body" | "td" | "th" | "caption"))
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

pub(super) fn visible_content(runtime: &PageScriptHost, handle: DomHandle, node: &Node) -> bool {
    match node.node_type() {
        NodeType::Text | NodeType::CDataSection => node
            .character_data_value()
            .is_some_and(|data| !data.utf16_units().is_empty()),
        NodeType::Element => ComputedStyleRead::new(runtime, handle)
            .rendered_style_facts()
            .is_none_or(|style| style.display != ComputedDisplayKind::None),
        _ => false,
    }
}
