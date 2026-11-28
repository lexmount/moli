use super::line_break::table;
use super::{
    boundary_order, collapse_editing_selection, fragment_insertion_point, lift_editing_boundary,
    new_editing_range, range, range_insert_node_at_boundary, split_editing_ancestor,
};
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};
use crate::util::node_wrapper_from_handle;

pub(crate) fn replace_editable_selection_horizontal_rule(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let snapshot = runtime.document_editing_selection(document)?;
    let order = boundary_order(dom, snapshot.start, snapshot.end)?;
    let [mut start, mut end] = if order.is_gt() {
        [snapshot.end, snapshot.start]
    } else {
        [snapshot.start, snapshot.end]
    };
    if !order.is_eq() {
        let bounds = [start, end];
        [start, end] = table::selection_boundaries(runtime, bounds, &is_editable)
            .or_else(|| table::spans_partial_table_edges(dom, bounds).then_some(bounds))?;
        start = lift_rule_boundary(dom, host, start, false)?;
        end = lift_rule_boundary(dom, host, end, true)?;
    }
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let caret = new_editing_range(scope, document, start, start)?;
    let deletions = editable_spans(runtime, host, start, end, &is_editable)?
        .into_iter()
        .map(|bounds| {
            // A protected cell can split a selection at a row boundary.
            // Resolve the resulting span to cell contents before deleting it.
            let [from, to] =
                table::selection_boundaries(runtime, bounds, &is_editable).unwrap_or(bounds);
            new_editing_range(scope, document, from, to)
        })
        .collect::<Option<Vec<_>>>()?;

    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        for deletion in deletions {
            let points = range::native_range_boundary_handles(scope, deletion)?;
            let bounds = [points.start, points.end].map(|point| Boundary {
                container: point.container,
                offset: point.offset,
            });
            table::delete_contents(
                scope,
                runtime_ptr,
                document,
                deletion,
                bounds,
                false,
                &is_editable,
            )?;
        }

        let start = range::native_range_boundary_handles(scope, caret)?.start;
        let start = Boundary {
            container: start.container,
            offset: start.offset,
        };
        let runtime = unsafe { &*runtime_ptr };
        if !is_editable(runtime, start.container) {
            return None;
        }
        let (parent, offset) = if let Some(ancestor) =
            rule_split_ancestor(runtime.dom_host(), host, start.container)
        {
            split_editing_ancestor(
                scope,
                runtime_ptr,
                document,
                caret,
                start,
                ancestor,
                &is_editable,
            )?
        } else {
            fragment_insertion_point(runtime, start.container, start.offset)
        };
        if !is_editable(unsafe { &*runtime_ptr }, parent) {
            return None;
        }
        let rule = unsafe { &mut *runtime_ptr }
            .dom_host_mut()
            .create_element_without_attributes_for_document(
                document,
                "hr".to_owned(),
                XHTML_NS.to_owned(),
                None,
            );
        let parent_node = node_wrapper_from_handle(scope, parent)?;
        let rule_node = node_wrapper_from_handle(scope, rule)?;
        range_insert_node_at_boundary(scope, caret, parent_node, offset, rule_node)?;
        let dom = unsafe { &*runtime_ptr }.dom_host();
        let parent = dom.parent_node(rule)?;
        let offset = dom.child_index(parent, rule)? as u32 + 1;
        collapse_editing_selection(scope, selection, parent, offset)
    })
}

fn lift_rule_boundary(
    dom: &DomHost,
    host: DomHandle,
    point: Boundary,
    after: bool,
) -> Option<Boundary> {
    let limit = std::iter::successors(Some(point.container), |&node| dom.parent_node(node)).find(
        |&node| {
            node == host
                || dom.node(node).is_some_and(|node| {
                    node.namespace() == Some(XHTML_NS)
                        && matches!(node.local_name(), Some("td" | "th" | "caption"))
                })
        },
    )?;
    Some(lift_editing_boundary(dom, limit, point, after))
}

fn editable_spans(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: Boundary,
    end: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Vec<[Boundary; 2]>> {
    if start == end {
        return Some(Vec::new());
    }
    let dom = runtime.dom_host();
    let mut spans = Vec::new();
    let mut from = start;
    // Split the deletion at non-editable subtrees. This also keeps enclosing
    // nodes alive when part of their content must survive the edit.
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        if !dom.node(handle)?.is_element() {
            continue;
        }
        let parent = dom.parent_node(handle)?;
        let index = dom.child_index(parent, handle)? as u32;
        let before = Boundary {
            container: parent,
            offset: index,
        };
        let after = Boundary {
            container: parent,
            offset: index + 1,
        };
        if !boundary_order(dom, before, end)?.is_lt() {
            break;
        }
        if !boundary_order(dom, start, after)?.is_lt() {
            continue;
        }
        if is_editable(runtime, handle) {
            pending.extend(dom.child_handles_reversed(handle));
        } else {
            if boundary_order(dom, from, before)?.is_lt() {
                spans.push([from, before]);
            }
            from = after;
        }
    }
    if boundary_order(dom, from, end)?.is_lt() {
        spans.push([from, end]);
    }
    Some(spans)
}

fn rule_split_ancestor(dom: &DomHost, host: DomHandle, container: DomHandle) -> Option<DomHandle> {
    let parent = if dom.node(container)?.is_element() {
        container
    } else {
        dom.parent_node(container)?
    };
    let ancestors = |start| {
        std::iter::successors(Some(start), |&node| dom.parent_node(node))
            .take_while(|&node| node != host)
    };
    // A phrasing ancestor bars a rule even when intermediate descendants
    // accept flow content. Start splitting at the outermost such ancestor.
    let phrasing = ancestors(parent)
        .filter(|&node| dom.node(node).is_some_and(requires_phrasing_content))
        .last();
    ancestors(phrasing.unwrap_or(parent))
        .take_while(|&node| {
            dom.node(node).is_some_and(|node| {
                requires_phrasing_content(node)
                    || (node.namespace() == Some(XHTML_NS)
                        && matches!(
                            node.local_name(),
                            Some(
                                "colgroup"
                                    | "dir"
                                    | "dl"
                                    | "hgroup"
                                    | "ol"
                                    | "table"
                                    | "tbody"
                                    | "tfoot"
                                    | "thead"
                                    | "tr"
                                    | "ul"
                            )
                        ))
            })
        })
        .last()
}

pub(super) fn requires_phrasing_content(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(
            node.local_name(),
            Some(
                "a" | "abbr"
                    | "acronym"
                    | "b"
                    | "bdi"
                    | "bdo"
                    | "big"
                    | "blink"
                    | "cite"
                    | "code"
                    | "dfn"
                    | "em"
                    | "font"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "i"
                    | "kbd"
                    | "listing"
                    | "mark"
                    | "marquee"
                    | "nobr"
                    | "p"
                    | "pre"
                    | "q"
                    | "rp"
                    | "rt"
                    | "ruby"
                    | "s"
                    | "samp"
                    | "small"
                    | "span"
                    | "strike"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "tt"
                    | "u"
                    | "var"
                    | "xmp"
            )
        )
}
