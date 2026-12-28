use super::block_selection::{
    extend_to_block, is_inline_node, node_edges, ordered_selection, visible_content,
};
use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::horizontal_rule::requires_phrasing_content;
use super::{boundary_order, is_prohibited_paragraph_child};
use crate::context_bootstrap::selection::selection_range;
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::DomHost;
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};

mod mutation;

const FORMATTABLE_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "div",
    "dt",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "main",
    "nav",
    "p",
    "pre",
    "section",
];

pub(crate) struct FormatBlockState {
    pub(crate) value: &'static str,
    pub(crate) indeterminate: bool,
}

enum FormatTarget {
    // Only interior cuts follow the block. Its outer edges can shift as
    // preceding targets are rewritten.
    Block(DomHandle, [Option<Boundary>; 2]),
    Siblings(Vec<DomHandle>),
}

pub(crate) fn format_block_host_allows_children(runtime: &PageScriptHost, host: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(host)
        .is_some_and(|node| node.namespace() == Some(XHTML_NS) && !requires_phrasing_content(node))
}

pub(crate) fn editable_selection_format_block_state(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<FormatBlockState> {
    let bounds = block_bounds(runtime, host, ordered_selection(runtime, document)?)?;
    let dom = runtime.dom_host();
    let mut value = None;
    let mut definition_list = None;
    let mut mixed = false;
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        let Some(cuts) = selection_overlap(dom, handle, bounds)? else {
            continue;
        };
        let node = dom.node(handle)?;
        if !visible_content(runtime, handle, node) || !is_editable(runtime, handle) {
            continue;
        }
        if dom.first_child(handle).is_some() {
            pending.extend(dom.child_handles_reversed(handle));
        } else if cuts.iter().all(Option::is_none) {
            let (tag, list) = format_at(dom, host, handle);
            if let Some(first) = value {
                mixed |= first != tag;
                if definition_list != list {
                    definition_list = None;
                }
            } else {
                value = Some(tag);
                definition_list = list;
            }
        }
    }
    Some(FormatBlockState {
        value: if mixed {
            definition_list.map_or("", |_| "dl")
        } else {
            value.unwrap_or("")
        },
        indeterminate: mixed,
    })
}

pub(crate) fn format_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    value: &str,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let name = value
        .strip_prefix('<')
        .and_then(|name| name.strip_suffix('>'))
        .unwrap_or(value);
    let tag = FORMATTABLE_TAGS
        .iter()
        .copied()
        .find(|tag| tag.eq_ignore_ascii_case(name))?;
    let runtime = unsafe { &*runtime_ptr };
    let [start, end] = ordered_selection(runtime, document)?;
    let bounds = block_bounds(runtime, host, [start, end])?;
    let targets = format_targets(runtime, host, bounds, tag, &is_editable)?;
    let backward = runtime.document_selection_is_backward(document);
    let dom = runtime.dom_host();
    let start_bookmark = SelectionBookmark::new(dom, start, false);
    let mut bookmarks = [
        start_bookmark,
        if start == end {
            start_bookmark
        } else {
            SelectionBookmark::new(dom, end, true)
        },
    ];
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut edit = mutation::BlockEdit::new(scope, runtime_ptr, document, host, &mut bookmarks);
        if !edit.apply(targets, start, start == end, tag, &is_editable)? {
            return Some(false);
        }
        let dom = unsafe { &*runtime_ptr }.dom_host();
        restore_editing_selection(scope, dom, selection, range, &bookmarks, backward)?;
        Some(true)
    })
}

fn block_bounds(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [Boundary; 2],
) -> Option<[Boundary; 2]> {
    Some([
        extend_to_block(runtime, host, start, false)?,
        extend_to_block(runtime, host, end, true)?,
    ])
}

fn selection_overlap(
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

fn format_at(dom: &DomHost, host: DomHandle, node: DomHandle) -> (&'static str, Option<DomHandle>) {
    for ancestor in std::iter::successors(Some(node), |&node| dom.parent_node(node)) {
        if ancestor == host || is_table_cell(dom, ancestor) {
            break;
        }
        if let Some(tag) = format_tag(dom, ancestor) {
            let definition_list = matches!(tag, "dd" | "dt")
                .then(|| {
                    dom.parent_node(ancestor)
                        .filter(|&node| dom.is_html_element_named(node, "dl"))
                })
                .flatten();
            return (tag, definition_list);
        }
    }
    ("", None)
}

fn format_tag(dom: &DomHost, node: DomHandle) -> Option<&'static str> {
    let element = dom.node(node)?.as_element()?;
    if element.namespace() != XHTML_NS {
        return None;
    }
    FORMATTABLE_TAGS
        .iter()
        .copied()
        .find(|&tag| tag == element.local_name())
}

fn is_table_cell(dom: &DomHost, node: DomHandle) -> bool {
    dom.is_html_element_named(node, "td")
        || dom.is_html_element_named(node, "th")
        || dom.is_html_element_named(node, "caption")
}

fn has_block_descendant(dom: &DomHost, node: DomHandle) -> bool {
    let mut pending = dom.child_handles_reversed(node).collect::<Vec<_>>();
    while let Some(child) = pending.pop() {
        if dom.node(child).is_some_and(is_prohibited_paragraph_child) {
            return true;
        }
        pending.extend(dom.child_handles_reversed(child));
    }
    false
}

fn format_targets(
    runtime: &PageScriptHost,
    host: DomHandle,
    bounds: [Boundary; 2],
    tag: &str,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Vec<FormatTarget>> {
    let dom = runtime.dom_host();
    let mut targets = Vec::new();
    if !boundary_order(dom, bounds[0], bounds[1])?.is_lt() {
        return Some(targets);
    }
    let keep_definition_items =
        dom.is_html_element_named(host, "dl") && !matches!(tag, "dd" | "dt");
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
        let Some(cuts) = selection_overlap(dom, handle, bounds)? else {
            continue;
        };
        let node = dom.node(handle)?;
        let editable = is_editable(runtime, handle);
        let inline = is_inline_node(runtime, handle);
        let visible = visible_content(runtime, handle, node);
        if editable
            && visible
            && format_tag(dom, handle).is_some()
            && !(keep_definition_items && dom.parent_node(handle) == Some(host))
            && !has_block_descendant(dom, handle)
        {
            targets.push(FormatTarget::Block(handle, cuts));
        } else if cuts.iter().all(Option::is_none)
            && (editable
                || inline
                    && dom
                        .parent_node(handle)
                        .is_some_and(|parent| is_editable(runtime, parent)))
            && (!is_prohibited_paragraph_child(node)
                || node.is_html_element_named("xmp")
                || node.is_html_element_named("listing"))
            && !has_block_descendant(dom, handle)
        {
            if let Some(FormatTarget::Siblings(nodes)) = targets.last_mut()
                && let Some(&previous) = nodes.last()
                && dom.next_sibling(previous) == Some(handle)
                && !dom.is_html_element_named(previous, "br")
                && (!visible || inline)
                && (is_inline_node(runtime, previous)
                    || dom
                        .node(previous)
                        .is_some_and(|node| !visible_content(runtime, previous, node)))
            {
                nodes.push(handle);
            } else {
                targets.push(FormatTarget::Siblings(vec![handle]));
            }
        } else if editable && visible {
            // An existing wrapper for an entire list already represents this format.
            if format_tag(dom, handle) == Some(tag)
                && dom.child_handles(handle).all(|child| {
                    dom.is_html_element_named(child, "ol") || dom.is_html_element_named(child, "ul")
                })
            {
                continue;
            }
            pending.extend(dom.child_handles_reversed(handle));
        }
    }
    Some(targets)
}
