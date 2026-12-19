use super::{DomHandle, PageScriptHost, XHTML_NS, create_break, is_text, new_editing_range, range};
use crate::context_bootstrap::range_algorithms::range_delete_contents;
use crate::context_bootstrap::selection::editing::{boundary_of_node, boundary_order};
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::SelectionBoundarySnapshot;

fn in_grid(node: &Node) -> bool {
    node.is_html_element_named("table")
        || super::super::block_selection::is_table_row_container(node)
}

fn next_cell_start(
    runtime: &PageScriptHost,
    table: DomHandle,
    start: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<SelectionBoundarySnapshot> {
    let dom = runtime.dom_host();
    cells_in_table(dom, table)
        .filter(|&cell| is_editable(runtime, cell))
        .map(|container| SelectionBoundarySnapshot {
            container,
            offset: 0,
        })
        .find(|&point| boundary_order(dom, start, point).is_some_and(|order| order.is_le()))
}

pub(in crate::context_bootstrap::selection::editing) fn paragraph_cell_start(
    runtime: &PageScriptHost,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<SelectionBoundarySnapshot> {
    let dom = runtime.dom_host();
    let node = dom.node(point.container)?;
    if !in_grid(node)
        && !node.is_html_element_named("colgroup")
        && !node.is_html_element_named("col")
    {
        return None;
    }
    next_cell_start(
        runtime,
        enclosing_table(dom, point.container)?,
        point,
        is_editable,
    )
}

pub(in crate::context_bootstrap::selection::editing) fn selection_boundaries(
    runtime: &PageScriptHost,
    [start, end]: [SelectionBoundarySnapshot; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<[SelectionBoundarySnapshot; 2]> {
    let dom = runtime.dom_host();
    let table = enclosing_table(dom, start.container);
    // The cell-local edit cannot safely delete a selection that cuts across
    // the edge of a table. A table selected from outside uses the normal range.
    if table != enclosing_table(dom, end.container) {
        return None;
    }
    let Some(table) = table else {
        return Some([start, end]);
    };
    // Element boundary points can describe a row or a set of cells. Move
    // those endpoints into the cells before creating the deletion range.
    let start = if in_grid(dom.node(start.container)?) {
        next_cell_start(runtime, table, start, is_editable)?
    } else {
        start
    };
    let end = if in_grid(dom.node(end.container)?) {
        cells_in_table(dom, table)
            .filter(|&cell| is_editable(runtime, cell))
            .rev()
            .map(|container| SelectionBoundarySnapshot {
                container,
                offset: dom.child_handles(container).count() as u32,
            })
            .find(|&point| boundary_order(dom, point, end).is_some_and(|order| order.is_le()))?
    } else {
        end
    };
    (enclosing_cell(dom, start.container).is_some() == enclosing_cell(dom, end.container).is_some()
        && boundary_order(dom, start, end)?.is_le())
    .then_some([start, end])
}

pub(in crate::context_bootstrap::selection::editing) fn spans_partial_table_edges(
    dom: &DomHost,
    [start, end]: [SelectionBoundarySnapshot; 2],
) -> bool {
    let first = enclosing_table(dom, start.container);
    let last = enclosing_table(dom, end.container);
    let at_edge = |point: SelectionBoundarySnapshot, table, trailing| {
        let Some(parent) = dom.parent_node(table) else {
            return false;
        };
        if enclosing_table(dom, parent).is_some() {
            return false;
        }
        // Between two tables both endpoint cells survive and the selected
        // cells in between are cleared in place. If one endpoint is outside
        // a table, retain the first/last-cell restriction for that edge.
        if first.is_some() && last.is_some() {
            return enclosing_cell(dom, point.container).is_some();
        }
        let mut cells = cells_in_table(dom, table);
        let edge_cell = if trailing {
            cells.next_back()
        } else {
            cells.next()
        };
        edge_cell.is_some() && enclosing_cell(dom, point.container) == edge_cell
    };
    first != last
        && first.is_none_or(|table| at_edge(start, table, true))
        && last.is_none_or(|table| at_edge(end, table, false))
}

pub(in crate::context_bootstrap::selection::editing) fn delete_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    [start, end]: [SelectionBoundarySnapshot; 2],
    pad_other_cells: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let Some((first, last, table)) = spanning_cells(dom, start.container, end.container) else {
        let bounds = [start, end];
        if !spans_partial_table_edges(dom, bounds) {
            return range_delete_contents(scope, range);
        }
        return delete_across_table_edges(scope, runtime_ptr, document, range, bounds, is_editable);
    };
    // Keep the table grid intact. Range.deleteContents on the original
    // endpoints would remove fully selected cells and rows.
    let cells = cells_in_table(dom, table).collect::<Vec<_>>();
    let from = cells.iter().position(|&cell| cell == first)?;
    let to = cells.iter().position(|&cell| cell == last)?;
    let segments = cells
        .get(from..=to)?
        .iter()
        .copied()
        .filter(|&cell| is_editable(runtime, cell))
        .map(|cell| {
            let from = if cell == first {
                start
            } else {
                SelectionBoundarySnapshot {
                    container: cell,
                    offset: 0,
                }
            };
            let to = if cell == last {
                end
            } else {
                SelectionBoundarySnapshot {
                    container: cell,
                    offset: dom.child_handles(cell).count() as u32,
                }
            };
            (cell, from, to)
        })
        .collect::<Vec<_>>();
    let live_ranges = segments
        .into_iter()
        .map(|(cell, from, to)| Some((cell, new_editing_range(scope, document, from, to)?)))
        .collect::<Option<Vec<_>>>()?;
    for (cell, range) in live_ranges {
        let bounds = range::native_range_boundary_handles(scope, range)?;
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        // Tree mutation reactions can move a cell or its contents.
        if enclosing_table(dom, cell) != Some(table)
            || [bounds.start.container, bounds.end.container]
                .into_iter()
                .any(|node| enclosing_cell(dom, node) != Some(cell) || !is_editable(runtime, node))
        {
            return None;
        }
        range_delete_contents(scope, range)?;
    }
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let row = dom.parent_node(first);
    let cells_to_pad = if pad_other_cells {
        // The first cell receives the replacement. Keep an editable line
        // in each following cell whose selected contents were cleared.
        &cells[from + 1..=to]
    } else if row.is_some() && row == dom.parent_node(last) && is_empty_cell(runtime, first) {
        &cells[to..=to]
    } else {
        &[]
    };
    for &cell in cells_to_pad {
        pad_empty_cell(scope, runtime_ptr, document, table, cell, is_editable)?;
    }
    Some(())
}

pub(super) fn clear_selected_cells(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    [start, end]: [SelectionBoundarySnapshot; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let table = enclosing_table(unsafe { &*runtime_ptr }.dom_host(), start.container)?;
    let range = new_editing_range(scope, document, start, end)?;
    delete_contents(
        scope,
        runtime_ptr,
        document,
        range,
        [start, end],
        true,
        is_editable,
    )?;
    // There is no replacement in the first cell to hold its line open.
    pad_empty_cell(
        scope,
        runtime_ptr,
        document,
        table,
        start.container,
        is_editable,
    )
}

fn pad_empty_cell(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    table: DomHandle,
    cell: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &mut *runtime_ptr };
    if enclosing_table(runtime.dom_host(), cell) == Some(table)
        && is_editable(runtime, cell)
        && is_empty_cell(runtime, cell)
    {
        let placeholder = create_break(runtime, document);
        runtime
            .append_child(scope, runtime_ptr, cell, placeholder)
            .then_some(())?;
    }
    Some(())
}

fn delete_across_table_edges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    [start, end]: [SelectionBoundarySnapshot; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let tables = [start, end].map(|point| enclosing_table(dom, point.container));
    let mut ranges = Vec::new();
    let mut from = start;
    // A partially selected table keeps its grid, including columns and empty
    // rows before the first cell or after the last cell.
    for table in tables.into_iter().flatten() {
        for node in dom.elements_by_tag_name(table, "*", true) {
            let element = dom.node(node)?.as_element()?;
            if element.namespace() != XHTML_NS
                || !matches!(
                    element.local_name(),
                    "col" | "colgroup" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td"
                )
                || enclosing_table(dom, node) != Some(table)
            {
                continue;
            }
            let before = boundary_of_node(dom, node, false)?;
            let after = boundary_of_node(dom, node, true)?;
            if boundary_order(dom, after, end)?.is_gt() {
                continue;
            }
            // Skipping a complete section or row below also skips all its
            // descendants. Clear the selected cells independently, using
            // the original start even after the grid boundary has advanced.
            if is_cell(dom, node)
                && boundary_order(dom, start, before)?.is_le()
                && is_editable(runtime, node)
                && dom.first_child(node).is_some()
            {
                let first = SelectionBoundarySnapshot {
                    container: node,
                    offset: 0,
                };
                let last = SelectionBoundarySnapshot {
                    container: node,
                    offset: dom.child_handles(node).count() as u32,
                };
                ranges.push(new_editing_range(scope, document, first, last)?);
            }
            if boundary_order(dom, from, before)?.is_le() {
                if from != before {
                    ranges.push(new_editing_range(scope, document, from, before)?);
                }
                from = after;
            }
        }
    }
    if from == start {
        return range_delete_contents(scope, range);
    }
    if from != end {
        ranges.push(new_editing_range(scope, document, from, end)?);
    }
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        for range in ranges {
            range_delete_contents(scope, range)?;
        }
        Some(())
    })
}

fn is_empty_cell(runtime: &PageScriptHost, cell: DomHandle) -> bool {
    let dom = runtime.dom_host();
    dom.child_handles(cell).all(|child| {
        is_text(runtime, child)
            && dom
                .node(child)
                .and_then(|node| node.character_data_value())
                .is_some_and(|data| data.utf16_units().is_empty())
    })
}

fn spanning_cells(
    dom: &DomHost,
    start: DomHandle,
    end: DomHandle,
) -> Option<(DomHandle, DomHandle, DomHandle)> {
    let first = enclosing_cell(dom, start)?;
    let last = enclosing_cell(dom, end)?;
    let table = enclosing_table(dom, first)?;
    (first != last && enclosing_table(dom, last) == Some(table)).then_some((first, last, table))
}

pub(in crate::context_bootstrap::selection::editing) fn enclosing_cell(
    dom: &DomHost,
    node: DomHandle,
) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .find(|&node| is_cell(dom, node))
}

pub(in crate::context_bootstrap::selection::editing) fn is_cell(
    dom: &DomHost,
    node: DomHandle,
) -> bool {
    dom.is_html_element_named(node, "td") || dom.is_html_element_named(node, "th")
}

fn enclosing_table(dom: &DomHost, node: DomHandle) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .find(|&node| dom.is_html_element_named(node, "table"))
}

fn cells_in_table(
    dom: &DomHost,
    table: DomHandle,
) -> impl DoubleEndedIterator<Item = DomHandle> + '_ {
    dom.elements_by_tag_name(table, "*", true)
        .into_iter()
        .filter(move |&node| is_cell(dom, node) && enclosing_table(dom, node) == Some(table))
}
