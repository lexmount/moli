use super::{
    boundary_at_ancestor_edge, boundary_of_node, copy_editing_element, create_editing_element,
    lone_editor_break,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node, NodeType};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Items,
    Descriptions,
}

impl List {
    fn container(node: &Node) -> Option<Self> {
        match (node.namespace()?, node.local_name()?) {
            (XHTML_NS, "ol" | "ul" | "dir" | "menu") => Some(Self::Items),
            (XHTML_NS, "dl") => Some(Self::Descriptions),
            _ => None,
        }
    }

    fn item(node: &Node) -> Option<Self> {
        match (node.namespace()?, node.local_name()?) {
            (XHTML_NS, "li") => Some(Self::Items),
            (XHTML_NS, "dt" | "dd") => Some(Self::Descriptions),
            _ => None,
        }
    }

    fn accepts(self, dom: &DomHost, fragment: DomHandle) -> bool {
        let mut found = false;
        for child in dom.child_handles(fragment) {
            let Some(node) = dom.node(child) else {
                return false;
            };
            if Self::item(node) == Some(self) {
                found = true;
            } else if node.node_type() != NodeType::Comment
                && !node
                    .as_text()
                    .is_some_and(|text| text.data().chars().all(|c| c.is_ascii_whitespace()))
            {
                return false;
            }
        }
        found
    }
}

// Stop at the nearest item. A paste in a nested list or table cell must
// never split a more distant list that happens to accept the pasted nodes.
fn enclosing_item(
    dom: &DomHost,
    mut current: DomHandle,
    host: DomHandle,
) -> Option<(DomHandle, List)> {
    while current != host {
        let node = dom.node(current)?;
        let parent = dom.parent_node(current)?;
        if let Some(kind) = List::item(node) {
            return (List::container(dom.node(parent)?) == Some(kind)).then_some((current, kind));
        }
        if List::container(node).is_some()
            || node.is_html_element_named("td")
            || node.is_html_element_named("th")
        {
            break;
        }
        current = parent;
    }
    None
}

pub(super) fn adjust_selection(
    runtime: &mut PageScriptHost,
    fragment: DomHandle,
    host: DomHandle,
    start: &mut Boundary,
    end: &mut Boundary,
) -> Option<()> {
    let dom = runtime.dom_host();
    if start.container != host
        && start.container == end.container
        && start.offset == 0
        && end.offset as usize == dom.child_handles(start.container).count()
        && let Some(kind) = List::container(dom.node(start.container)?)
        && !kind.accepts(dom, fragment)
    {
        let list = start.container;
        *start = boundary_of_node(dom, list, false)?;
        *end = boundary_of_node(dom, list, true)?;
        return Some(());
    }
    let Some((item, kind)) = enclosing_item(dom, start.container, host) else {
        return Some(());
    };
    let placeholder = start.container == end.container
        && start.offset == end.offset
        && (dom.child_handles(item).next().is_none() || lone_editor_break(dom, item).is_some());
    if !placeholder
        && (boundary_at_ancestor_edge(dom, *start, item) != Some(false)
            || boundary_at_ancestor_edge(dom, *end, item) != Some(true))
    {
        return Some(());
    }

    // Only unwrap a complete pasted list when it replaces a placeholder.
    // Inside a nonempty item the pasted list remains a sublist.
    let wrapper = dom.child_handles(fragment).next().filter(|&node| {
        placeholder
            && dom.next_sibling(node).is_none()
            && dom.node(node).and_then(List::container) == Some(kind)
    });
    if !kind.accepts(dom, wrapper.unwrap_or(fragment)) {
        return Some(());
    }
    *start = boundary_of_node(dom, item, false)?;
    *end = boundary_of_node(dom, item, true)?;
    if let Some(wrapper) = wrapper {
        let dom = runtime.dom_host_mut();
        for child in dom.child_nodes(wrapper)? {
            dom.append_child_without_mutation_effects(fragment, child)
                .then_some(())?;
        }
        dom.remove_child_without_mutation_effects(fragment, wrapper)
            .then_some(())?;
    }
    Some(())
}

pub(super) fn prepare_insertion(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    fragment: DomHandle,
    mut last: DomHandle,
    container: DomHandle,
    host: DomHandle,
) -> Option<(DomHandle, Option<DomHandle>)> {
    let dom = runtime.dom_host();
    let list = List::container(dom.node(container)?);
    let mut split = None;
    if let Some(kind) = list {
        if kind.accepts(dom, fragment) {
            return Some((last, None));
        }
        // Replacing an entire item with a paragraph puts the paragraph
        // between the two remaining parts of the list.
        split = (container != host).then_some(container);
    } else if let Some((item, kind)) = enclosing_item(dom, container, host)
        && kind.accepts(dom, fragment)
    {
        return Some((last, Some(item)));
    }

    // Repair orphan items while the fragment is still detached. Keep the
    // caret after the pasted item even when it needs a new dl parent.
    if !dom
        .child_handles(fragment)
        .any(|node| dom.node(node).and_then(List::item).is_some())
    {
        return Some((last, split));
    }
    let separator = dom
        .node(document)?
        .as_document()?
        .paragraph_separator()
        .tag_name();
    let mut descriptions = None;
    for child in dom.child_nodes(fragment)? {
        let kind = List::item(runtime.dom_host().node(child)?);
        if kind != Some(List::Descriptions) {
            descriptions = None;
        }
        match kind {
            Some(List::Items) => {
                let paragraph = copy_editing_element(runtime, document, child, separator, false)?;
                let dom = runtime.dom_host_mut();
                for content in dom.child_nodes(child)? {
                    dom.append_child_without_mutation_effects(paragraph, content)
                        .then_some(())?;
                }
                dom.insert_before_without_mutation_effects(fragment, paragraph, Some(child))
                    .then_some(())?;
                dom.remove_child_without_mutation_effects(fragment, child)
                    .then_some(())?;
                if child == last {
                    last = paragraph;
                }
            }
            Some(List::Descriptions) => {
                let dl = if let Some(dl) = descriptions {
                    dl
                } else {
                    let dl = create_editing_element(runtime, document, "dl");
                    runtime
                        .dom_host_mut()
                        .insert_before_without_mutation_effects(fragment, dl, Some(child))
                        .then_some(())?;
                    descriptions = Some(dl);
                    dl
                };
                runtime
                    .dom_host_mut()
                    .append_child_without_mutation_effects(dl, child)
                    .then_some(())?;
            }
            None => {}
        }
    }
    Some((last, split))
}
