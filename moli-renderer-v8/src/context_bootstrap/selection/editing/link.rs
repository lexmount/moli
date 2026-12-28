use std::{cmp::Ordering, ops::Range};

use super::line_break::is_inline_container;
use super::{
    editing_boundary_length, is_inline_formatting, new_editing_range,
    range_insert_node_at_boundary, split_editing_ancestor,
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
use crate::range_boundary::point_order_in_dom;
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

enum SelectionBookmark {
    Point(Boundary),
    Beside { child: DomHandle, after: bool },
}

impl SelectionBookmark {
    fn new(dom: &DomHost, point: Boundary, after: bool) -> Self {
        if let Some(index) = (point.offset as usize).checked_sub(usize::from(after))
            && let Some(child) = dom.child_handles(point.container).nth(index)
        {
            return Self::Beside { child, after };
        }
        let adjacent = if after {
            dom.first_child(point.container)
        } else {
            dom.child_handles(point.container).last()
        };
        if let Some(child) = adjacent {
            return Self::Beside {
                child,
                after: !after,
            };
        }
        Self::Point(point)
    }

    fn follow_split_text(&mut self, node: DomHandle, from: usize, selected: DomHandle) {
        if let Self::Point(point) = self
            && point.container == node
            && point.offset as usize >= from
        {
            point.container = selected;
            point.offset -= from as u32;
        }
    }

    fn follow_removed_container(
        &mut self,
        dom: &DomHost,
        removed: DomHandle,
        destination: Boundary,
        count: u32,
        after: bool,
    ) {
        let (offset, after) = match *self {
            Self::Point(point) if point.container == removed => (point.offset, after),
            Self::Beside { child, after } if child == removed => {
                (if after { count } else { 0 }, after)
            }
            _ => return,
        };
        *self = Self::new(
            dom,
            Boundary {
                container: destination.container,
                offset: destination.offset + offset,
            },
            after,
        );
    }

    fn resolve(&self, dom: &DomHost) -> Option<Boundary> {
        match *self {
            Self::Point(point) => Some(point),
            Self::Beside { child, after } => {
                let container = dom.parent_node(child)?;
                let index = dom.child_index(container, child)?;
                Some(Boundary {
                    container,
                    offset: index as u32 + u32::from(after),
                })
            }
        }
    }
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
            restore_link_selection(
                scope,
                unsafe { &*runtime_ptr }.dom_host(),
                selection,
                range,
                &bookmarks,
                backward,
            )?;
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
            anchors.push((anchor, element.attributes().len() == 1));
        }
    }
    if anchors.is_empty() {
        return Some(false);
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
        let mut unwrapped = false;
        for (anchor, unwrap) in anchors {
            if !unwrap {
                unsafe { &mut *runtime_ptr }
                    .remove_attribute_ns_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        anchor,
                        None,
                        "href",
                    )
                    .then_some(())?;
                continue;
            }
            let dom = unsafe { &*runtime_ptr }.dom_host();
            let parent = dom.parent_node(anchor)?;
            let destination = Boundary {
                container: parent,
                offset: dom.child_index(parent, anchor)? as u32,
            };
            let children = dom.child_handles(anchor).collect::<Vec<_>>();
            let count = children.len() as u32;
            move_link_children(scope, runtime_ptr, children, parent, Some(anchor))?;
            unsafe { &mut *runtime_ptr }
                .remove_child_appending_to_current_reaction_queue(
                    scope,
                    runtime_ptr,
                    parent,
                    anchor,
                )
                .then_some(())?;
            let dom = unsafe { &*runtime_ptr }.dom_host();
            for (bookmark, after) in bookmarks.iter_mut().zip([false, true]) {
                bookmark.follow_removed_container(dom, anchor, destination, count, after);
            }
            unwrapped = true;
        }
        if unwrapped {
            restore_link_selection(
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

fn restore_link_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dom: &DomHost,
    selection: v8::Local<'s, v8::Object>,
    range: v8::Local<'s, v8::Object>,
    bookmarks: &[SelectionBookmark; 2],
    backward: bool,
) -> Option<()> {
    let start = bookmarks[0].resolve(dom)?;
    let end = bookmarks[1].resolve(dom)?;
    let (anchor, focus, direction) = if start == end {
        (start, end, "none")
    } else if backward {
        (end, start, "backward")
    } else {
        (start, end, "forward")
    };
    let anchor_node = node_wrapper_from_handle(scope, anchor.container)?;
    let focus_node = node_wrapper_from_handle(scope, focus.container)?;
    selection_store(
        scope,
        selection,
        range,
        anchor_node,
        anchor.offset,
        focus_node,
        focus.offset,
        direction,
    );
    selection_dispatch_change(scope);
    Some(())
}

fn boundary_order(dom: &DomHost, left: Boundary, right: Boundary) -> Option<Ordering> {
    point_order_in_dom(
        dom,
        left.container,
        left.offset,
        right.container,
        right.offset,
    )
}

fn lift_boundary(dom: &DomHost, host: DomHandle, mut point: Boundary, after: bool) -> Boundary {
    while point.container != host {
        let Some(node) = dom.node(point.container) else {
            break;
        };
        let edge = if after {
            editing_boundary_length(dom, node, point.container)
        } else {
            0
        };
        if point.offset as usize != edge {
            break;
        }
        let Some(parent) = dom.parent_node(point.container) else {
            break;
        };
        let Some(index) = dom.child_index(parent, point.container) else {
            break;
        };
        point = Boundary {
            container: parent,
            offset: index as u32 + u32::from(after),
        };
    }
    point
}

fn plan_link_changes(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: Boundary,
    end: Boundary,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<LinkChanges> {
    let dom = runtime.dom_host();
    let start = lift_boundary(dom, host, start, false);
    let end = lift_boundary(dom, host, end, true);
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
            let data = node
                .data_value()
                .map(crate::dom::native::DomStringValue::from)?;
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
        if entire_node
            && inline_or_image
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
                    || matches!(
                        element.content_editable_state(),
                        ContentEditableState::False | ContentEditableState::PlaintextOnly
                    )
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
                .data_value()
                .map(crate::dom::native::DomStringValue::from)?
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
    move_link_children(scope, runtime_ptr, selected, anchor, before)?;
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
        move_link_children(scope, runtime_ptr, children, anchor, None)?;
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

fn move_link_children(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    children: Vec<DomHandle>,
    parent: DomHandle,
    reference: Option<DomHandle>,
) -> Option<()> {
    for node in children {
        unsafe { &mut *runtime_ptr }
            .move_before_preserving_state_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                node,
                reference,
            )
            .then_some(())?;
    }
    Some(())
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
