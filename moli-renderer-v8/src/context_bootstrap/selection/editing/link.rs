use std::ops::Range;

use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::deletion::exclude_line_placeholder;
use super::inline_style::{editing_styles_at_caret, first_formattable_leaf, format_inserted_text};
use super::line_break::is_inline_container;
use super::{
    boundary_order, is_inline_formatting, lift_editing_boundary, move_editing_nodes,
    new_editing_range, range, range_insert_node_at_boundary, split_editing_ancestor,
    unwrap_editing_element,
};
use crate::context_bootstrap::selection::{
    selection_dispatch_change, selection_range, selection_store,
};
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Element, Node, NodeType};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot, document::XHTML_NS, element::ComputedStyleRead,
};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use crate::util::node_wrapper_from_handle;

type Boundary = SelectionBoundarySnapshot;

#[derive(Default)]
struct LinkChanges {
    anchors: Vec<DomHandle>,
    runs: Vec<Vec<LinkPiece>>,
}

struct LinkPiece {
    node: DomHandle,
    text: Option<Range<usize>>,
    collapsible_space: bool,
}

pub(crate) fn link_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    href: &str,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let snapshot = runtime.document_editing_selection(document)?;
    let dom = runtime.dom_host();
    let order = boundary_order(dom, snapshot.start, snapshot.end)?;
    let (start, end) = if order.is_gt() {
        (snapshot.end, snapshot.start)
    } else {
        (snapshot.start, snapshot.end)
    };
    let backward = runtime.document_selection_is_backward(document);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    if order.is_eq() {
        let existing = anchor_ancestor(dom, start.container);
        let styles = editing_styles_at_caret(runtime, document, host);
        return with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
            if let Some((anchor, true)) = existing {
                return Some(set_link_href(scope, runtime_ptr, anchor, href));
            }
            let (container, offset) = if let Some((anchor, false)) = existing {
                split_editing_ancestor(
                    scope,
                    runtime_ptr,
                    document,
                    range,
                    start,
                    anchor,
                    &is_editable,
                )?
            } else {
                (start.container, start.offset)
            };
            let start_node = node_wrapper_from_handle(scope, container)?;
            let anchor = create_link_element(scope, runtime_ptr, document, href)?;
            let text = unsafe { &mut *runtime_ptr }.create_text_node_for_document(document, href);
            unsafe { &mut *runtime_ptr }
                .insert_before_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    anchor,
                    text,
                    None,
                )
                .then_some(())?;
            let anchor_node = node_wrapper_from_handle(scope, anchor)?;
            range_insert_node_at_boundary(scope, range, start_node, offset, anchor_node)?;
            if let Some(styles) = styles {
                format_inserted_text(scope, runtime_ptr, document, text, styles)?;
            }
            selection_store(
                scope,
                selection,
                range,
                anchor_node,
                0,
                anchor_node,
                1,
                "forward",
            );
            selection_dispatch_change(scope);
            Some(true)
        });
    }

    let changes = plan_link_changes(runtime, host, start, end, &is_editable)?;
    let selected_link = !changes.anchors.is_empty();
    let mut bookmarks = [
        SelectionBookmark::new(dom, start, false),
        SelectionBookmark::new(dom, end, true),
    ];
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut changed = false;
        for anchor in changes.anchors {
            changed |= set_link_href(scope, runtime_ptr, anchor, href);
        }
        let mut wrapped = false;
        for run in changes.runs {
            let Some(first) = run.iter().position(|piece| !piece.collapsible_space) else {
                continue;
            };
            let last = run.iter().rposition(|piece| !piece.collapsible_space)?;
            wrap_link_run(
                scope,
                runtime_ptr,
                document,
                href,
                &run[first..=last],
                &mut bookmarks,
                &is_editable,
            )?;
            wrapped = true;
        }
        if wrapped {
            restore_editing_selection(
                scope,
                unsafe { &*runtime_ptr }.dom_host(),
                selection,
                range,
                &bookmarks,
                backward,
            )?;
        }
        // Reapplying the same href to selected text still reports insertLink.
        if selected_link && !changed && !wrapped {
            let runtime = unsafe { &*runtime_ptr };
            return Some(first_formattable_leaf(runtime, document, host, [start, end]).is_some());
        }
        Some(changed || wrapped)
    })
}

pub(crate) fn unlink_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let snapshot = runtime.document_editing_selection(document)?;
    let dom = runtime.dom_host();
    let (start, end) = if boundary_order(dom, snapshot.start, snapshot.end)?.is_gt() {
        (snapshot.end, snapshot.start)
    } else {
        (snapshot.start, snapshot.end)
    };
    let mut anchors = Vec::new();
    for anchor in dom.elements_by_tag_name_ns(host, Some(XHTML_NS), "a", false) {
        let element = dom.node(anchor)?.as_element()?;
        if element.attribute_ns("", "href").is_none() || !is_editable(runtime, anchor) {
            continue;
        }
        let parent = dom.parent_node(anchor)?;
        let index = dom.child_index(parent, anchor)? as u32;
        let before = Boundary {
            container: parent,
            offset: index,
        };
        let after = Boundary {
            container: parent,
            offset: index + 1,
        };
        // Keep the original DOM boundaries so a caret inside a link can unlink it.
        if boundary_order(dom, start, after)?.is_lt() && boundary_order(dom, before, end)?.is_lt() {
            // Named anchors and links carrying other metadata keep their
            // identity. A class belongs to the link, whereas explicit
            // formatting can follow its contents into an inline wrapper.
            let presentation_only = element.attributes().iter().all(|attr| {
                attr.namespace().is_empty()
                    && matches!(attr.local_name(), "href" | "class" | "style")
            });
            let has_block = element.has_attribute("style")
                && dom.child_handles(anchor).any(|child| {
                    dom.node(child)
                        .is_some_and(super::is_prohibited_paragraph_child)
                });
            anchors.push((anchor, presentation_only && !has_block));
        }
    }
    if anchors.is_empty() {
        // Unlink reports input for selected content even without a link.
        // A caret or an empty editor's placeholder has no content to format.
        let end = exclude_line_placeholder(runtime, host, [start, end], &is_editable);
        return Some(first_formattable_leaf(runtime, document, host, [start, end]).is_some());
    }
    let backward = runtime.document_selection_is_backward(document);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let mut bookmarks = [
        SelectionBookmark::new(dom, start, false),
        SelectionBookmark::new(dom, end, true),
    ];
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut replaced = false;
        for (anchor, replace) in anchors {
            if replace {
                let wrapper = super::inline_style::unlinked_style_wrapper(
                    unsafe { &mut *runtime_ptr },
                    document,
                    anchor,
                );
                super::replace_editing_element(
                    scope,
                    runtime_ptr,
                    anchor,
                    wrapper,
                    &mut bookmarks,
                )?;
                replaced = true;
            } else {
                remove_link_href(scope, runtime_ptr, anchor)?;
            }
        }
        if replaced {
            restore_editing_selection(
                scope,
                unsafe { &*runtime_ptr }.dom_host(),
                selection,
                range,
                &bookmarks,
                backward,
            )?;
        }
        Some(true)
    })
}

pub(super) fn is_editing_link(node: &Node) -> bool {
    node.as_element().is_some_and(|element| {
        element.is_html_element("a")
            && element.has_attribute("href")
            && element.content_editable_state() == ContentEditableState::Inherit
            && !element.has_attribute("inert")
    })
}

pub(super) fn enclosing_link(dom: &DomHost, host: DomHandle, node: DomHandle) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .take_while(|&node| node != host)
        .find(|&node| dom.node(node).is_some_and(is_editing_link))
}

// Images and soft breaks track a live insertion point separately from the
// deletion range. Leave a surviving prefix linked when replacing its suffix.
pub(super) fn replacement_caret(
    dom: &DomHost,
    host: DomHandle,
    start: Boundary,
    end: Boundary,
) -> Option<Boundary> {
    if start.container != end.container
        && let Some(anchor) = exited_start_link(dom, host, start, end)
    {
        return super::boundary_of_node(dom, anchor, true);
    }
    Some(start)
}

pub(super) fn keyboard_typing_point(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    point: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<Boundary> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let (anchor, after) = if let Some(anchor) = enclosing_link(dom, host, point.container) {
        if runtime.document_typing_link(document) == Some(anchor) {
            return Some(point);
        }
        let after = point.offset != 0;
        let edge = lift_editing_boundary(dom, anchor, point, after);
        let offset = if after {
            dom.child_handles(anchor).count() as u32
        } else {
            0
        };
        if edge.container != anchor
            || edge.offset != offset
            || super::deletion::editing_block(runtime, anchor, point.container) != anchor
        {
            return Some(point);
        }
        (anchor, after)
    } else {
        // Deleting an adjacent text node can leave the caret in the parent
        // immediately before or after its only remaining child.
        let Some(child) = dom.first_child(point.container) else {
            return Some(point);
        };
        if dom.next_sibling(child).is_some() || !dom.node(child).is_some_and(is_editing_link) {
            return Some(point);
        }
        (child, point.offset != 0)
    };
    // A block-level link is itself the line being edited.
    if !is_editable(runtime, anchor)
        || !is_editable(runtime, dom.parent_node(anchor)?)
        || ComputedStyleRead::new(runtime, anchor)
            .rendered_style_facts()
            .is_some_and(|style| style.display != ComputedDisplayKind::Inline)
    {
        return Some(point);
    }
    share_link_formatting(scope, runtime_ptr, anchor)?;
    let runtime = unsafe { &*runtime_ptr };
    let outside = super::boundary_of_node(runtime.dom_host(), anchor, after)?;
    is_editable(runtime, outside.container).then_some(outside)
}

// When the entire link is one formatted text run, the same formatting
// applies to text typed just outside it. Move the original wrappers around
// the anchor, keeping its attributes and the linked text on their own nodes.
fn share_link_formatting(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    anchor: DomHandle,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(anchor)?;
    let mut inner = anchor;
    let text = loop {
        let Some(child) = dom.first_child(inner) else {
            return Some(());
        };
        if dom.next_sibling(child).is_some() {
            return Some(());
        }
        let node = dom.node(child)?;
        if node.as_text().is_some() {
            break child;
        }
        if !is_inline_formatting(node)
            || !node.as_element()?.attributes().is_empty()
            || ComputedStyleRead::new(runtime, child)
                .rendered_style_facts()
                .is_none_or(|style| style.display != ComputedDisplayKind::Inline)
        {
            return Some(());
        }
        inner = child;
    };
    if inner == anchor {
        return Some(());
    }
    let outer = dom.first_child(anchor)?;
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        for (child, from, to, reference) in [
            (text, inner, anchor, None),
            (outer, anchor, parent, Some(anchor)),
            (anchor, parent, inner, None),
        ] {
            PageScriptHost::preserve_ranges_when_moving_editing_children(
                scope,
                runtime_ptr,
                from,
                (to, reference),
                &[child],
                false,
                |scope| move_editing_nodes(scope, runtime_ptr, [child], to, reference),
            )?;
        }
        Some(())
    })
}

pub(super) fn exited_start_link(
    dom: &DomHost,
    host: DomHandle,
    start: Boundary,
    end: Boundary,
) -> Option<DomHandle> {
    let anchor = enclosing_link(dom, host, start.container)?;
    (!dom.dom().contains(anchor, end.container)).then_some(anchor)
}

pub(super) fn caret_after_link_replacement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    anchor: DomHandle,
    caret: v8::Local<'s, v8::Object>,
    keyboard: bool,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let point = range::native_range_boundary_handles(scope, caret)?.start;
    let Some(element) = dom
        .node(anchor)
        .filter(|node| is_editing_link(node))
        .and_then(Node::as_element)
    else {
        return Some(caret);
    };
    if !dom.dom().contains(anchor, point.container) {
        return Some(caret);
    }
    if !is_editable(runtime, anchor) || !is_editable(runtime, dom.parent_node(anchor)?) {
        return None;
    }
    let point = Boundary {
        container: point.container,
        offset: point.offset,
    };
    // A replacement extending past the link must not continue it. Keep a
    // surviving prefix linked and insert immediately after the anchor.
    let start = lift_editing_boundary(dom, anchor, point, false);
    if start.container != anchor || start.offset != 0 {
        if keyboard {
            share_link_formatting(scope, runtime_ptr, anchor)?;
        }
        let after = super::boundary_of_node(unsafe { &*runtime_ptr }.dom_host(), anchor, true)?;
        return new_editing_range(scope, document, after, after);
    }
    // A fully selected link loses its href but keeps other formatting.
    let unwrap = element.attributes().len() == 1;
    let mut bookmarks = [SelectionBookmark::new(dom, point, false); 2];
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        if unwrap {
            unwrap_editing_element(scope, runtime_ptr, anchor, &mut bookmarks)?;
            let point = bookmarks[0].resolve(unsafe { &*runtime_ptr }.dom_host())?;
            new_editing_range(scope, document, point, point)
        } else {
            remove_link_href(scope, runtime_ptr, anchor)?;
            Some(caret)
        }
    })
}

fn remove_link_href(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    anchor: DomHandle,
) -> Option<()> {
    unsafe { &mut *runtime_ptr }
        .remove_attribute_ns_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            anchor,
            None,
            "href",
        )
        .then_some(())
}

fn plan_link_changes(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: Boundary,
    end: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<LinkChanges> {
    let dom = runtime.dom_host();
    let endpoints = [start.container, end.container];
    let start = lift_editing_boundary(dom, host, start, false);
    let end = lift_editing_boundary(dom, host, end, true);
    let mut changes = LinkChanges::default();
    if !boundary_order(dom, start, end)?.is_lt() {
        return Some(changes);
    }
    let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
    while let Some(handle) = pending.pop() {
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
        if !boundary_order(dom, start, after)?.is_lt()
            || !boundary_order(dom, before, end)?.is_lt()
            || !is_editable(runtime, handle)
        {
            continue;
        }
        let node = dom.node(handle)?;
        if matches!(node.node_type(), NodeType::Text | NodeType::CDataSection) {
            let data = node.character_data_value()?;
            let units = data.utf16_units();
            let from = if start.container == handle {
                start.offset as usize
            } else {
                0
            };
            let to = if end.container == handle {
                end.offset as usize
            } else {
                units.len()
            };
            if from < to {
                let collapsible_space = units
                    .get(from..to)?
                    .iter()
                    .all(|unit| matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
                    && ComputedStyleRead::new(runtime, parent)
                        .rendered_style_facts()
                        .is_none_or(|style| {
                            style.white_space_collapse == ComputedWhiteSpaceCollapseKind::Collapse
                        });
                extend_link_run(
                    dom,
                    &mut changes.runs,
                    LinkPiece {
                        node: handle,
                        text: (from != 0 || to != units.len()).then_some(from..to),
                        collapsible_space,
                    },
                );
            }
            continue;
        }
        let Some(element) = node.as_element() else {
            continue;
        };
        let display = ComputedStyleRead::new(runtime, handle)
            .rendered_style_facts()
            .map(|style| style.display);
        if display == Some(ComputedDisplayKind::None) {
            continue;
        }
        let entire_node = !boundary_order(dom, start, before)?.is_gt()
            && !boundary_order(dom, end, after)?.is_lt();
        if element.is_html_element("a") {
            if entire_node || element.has_attribute("href") {
                changes.anchors.push(handle);
            } else {
                pending.extend(dom.child_handles_reversed(handle));
            }
            continue;
        }
        if prohibits_link_wrapper(element) {
            continue;
        }
        let inline_or_image = element.is_html_element("img")
            || display.map_or_else(|| is_inline_formatting(node), is_inline_container);
        // Lifting both text edges can make an enclosing inline appear
        // selected. Link its contents when the range began and ended
        // inside it. An explicit selection of the node still wraps it.
        if entire_node
            && inline_or_image
            && !endpoints
                .iter()
                .all(|&node| dom.dom().contains(handle, node))
            && element.attribute("tabindex").is_none()
            && link_can_contain_subtree(dom, handle)
        {
            extend_link_run(
                dom,
                &mut changes.runs,
                LinkPiece {
                    node: handle,
                    text: None,
                    collapsible_space: false,
                },
            );
        } else {
            pending.extend(dom.child_handles_reversed(handle));
        }
    }
    Some(changes)
}

fn prohibits_link_wrapper(element: &Element) -> bool {
    element.namespace() == XHTML_NS
        && matches!(
            element.local_name(),
            "button"
                | "input"
                | "select"
                | "textarea"
                | "label"
                | "iframe"
                | "object"
                | "embed"
                | "audio"
                | "video"
                | "script"
                | "style"
                | "template"
        )
}

fn link_can_contain_subtree(dom: &DomHost, root: DomHandle) -> bool {
    let mut pending = dom.child_handles(root).collect::<Vec<_>>();
    while let Some(child) = pending.pop() {
        if dom
            .node(child)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_element("a")
                    || prohibits_link_wrapper(element)
                    || element.attribute("tabindex").is_some()
                    || element.content_editable_state() == ContentEditableState::False
            })
        {
            return false;
        }
        pending.extend(dom.child_handles(child));
    }
    true
}

fn extend_link_run(dom: &DomHost, runs: &mut Vec<Vec<LinkPiece>>, piece: LinkPiece) {
    if let Some(previous) = runs.last_mut()
        && let Some(last) = previous.last()
        && dom.next_sibling(last.node) == Some(piece.node)
    {
        previous.push(piece);
    } else {
        runs.push(vec![piece]);
    }
}

fn wrap_link_run(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    href: &str,
    run: &[LinkPiece],
    bookmarks: &mut [SelectionBookmark; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let parent = unsafe { &*runtime_ptr }
        .dom_host()
        .parent_node(run.first()?.node)?;
    let mut selected = Vec::with_capacity(run.len());
    for piece in run {
        let mut node = piece.node;
        if let Some(offsets) = &piece.text {
            let original = unsafe { &*runtime_ptr }
                .dom_host()
                .node(node)?
                .character_data_value()?
                .utf16_units()
                .to_vec();
            let selected_prefix = original.get(..offsets.end)?;
            if offsets.end < original.len() {
                unsafe { &mut *runtime_ptr }.split_text(
                    scope,
                    runtime_ptr,
                    node,
                    offsets.end,
                    &original,
                )?;
            }
            if offsets.start != 0 {
                node = unsafe { &mut *runtime_ptr }.split_text(
                    scope,
                    runtime_ptr,
                    node,
                    offsets.start,
                    selected_prefix,
                )?;
                for bookmark in &mut *bookmarks {
                    bookmark.follow_split_text(piece.node, offsets.start, node);
                }
            }
        }
        selected.push(node);
    }
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let first = *selected.first()?;
    let last = *selected.last()?;
    if let Some((named, false)) = anchor_ancestor(dom, parent) {
        // Keep the named target and its unselected contents outside the new link.
        let start = Boundary {
            container: parent,
            offset: dom.child_index(parent, first)? as u32,
        };
        let end = Boundary {
            container: parent,
            offset: dom.child_index(parent, last)? as u32 + 1,
        };
        let range = new_editing_range(scope, document, start, end)?;
        split_editing_ancestor(scope, runtime_ptr, document, range, end, named, is_editable)?;
        let (container, offset) = split_editing_ancestor(
            scope,
            runtime_ptr,
            document,
            range,
            start,
            named,
            is_editable,
        )?;
        let selected_anchor = unsafe { &*runtime_ptr }
            .dom_host()
            .child_handles(container)
            .nth(offset as usize)?;
        return set_link_href(scope, runtime_ptr, selected_anchor, href).then_some(());
    }
    let previous = dom
        .node(first)?
        .prev_sibling()
        .filter(|&node| plain_link_matches(dom, node, href));
    let next = dom
        .next_sibling(last)
        .filter(|&node| plain_link_matches(dom, node, href));
    let (anchor, before) = if let Some(anchor) = previous {
        (anchor, None)
    } else if let Some(anchor) = next {
        (anchor, dom.first_child(anchor))
    } else {
        let anchor = create_link_element(scope, runtime_ptr, document, href)?;
        unsafe { &mut *runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                anchor,
                Some(first),
            )
            .then_some(())?;
        (anchor, None)
    };
    move_editing_nodes(scope, runtime_ptr, selected, anchor, before)?;
    if previous.is_some()
        && let Some(next) = next
    {
        let dom = unsafe { &*runtime_ptr }.dom_host();
        let destination = Boundary {
            container: anchor,
            offset: dom.child_handles(anchor).count() as u32,
        };
        let children = dom.child_handles(next).collect::<Vec<_>>();
        let count = children.len() as u32;
        move_editing_nodes(scope, runtime_ptr, children, anchor, None)?;
        unsafe { &mut *runtime_ptr }
            .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, next)
            .then_some(())?;
        let dom = unsafe { &*runtime_ptr }.dom_host();
        for (bookmark, after) in bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(dom, next, destination, count, after);
        }
    }
    Some(())
}

fn anchor_ancestor(dom: &DomHost, node: DomHandle) -> Option<(DomHandle, bool)> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node)).find_map(|handle| {
        let element = dom.node(handle)?.as_element()?;
        element
            .is_html_element("a")
            .then(|| (handle, element.has_attribute("href")))
    })
}

fn plain_link_matches(dom: &DomHost, node: DomHandle, href: &str) -> bool {
    // Extra attributes can give neighboring links different behavior or identity.
    dom.node(node)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.is_html_element("a")
                && element.attributes().len() == 1
                && element.attribute_ns("", "href") == Some(href)
        })
}

fn create_link_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    href: &str,
) -> Option<DomHandle> {
    let anchor = unsafe { &mut *runtime_ptr }
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            document,
            "a".to_owned(),
            XHTML_NS.to_owned(),
            None,
        );
    set_link_href(scope, runtime_ptr, anchor, href).then_some(anchor)
}

fn set_link_href(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    anchor: DomHandle,
    href: &str,
) -> bool {
    unsafe { &*runtime_ptr }
        .dom_host()
        .node(anchor)
        .and_then(Node::as_element)
        .and_then(|element| element.attribute("href"))
        != Some(href)
        && unsafe { &mut *runtime_ptr }.set_attribute_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            anchor,
            "href",
            href,
        )
}
