use super::super::block_selection::{is_inline_node, node_edges, visible_content};
use super::super::bookmarks::SelectionBookmark;
use super::super::horizontal_rule::requires_phrasing_content;
use super::super::line_break::white_space;
use super::super::{
    copy_editing_element, create_editing_element, editing_boundary_length,
    is_prohibited_paragraph_child, move_editing_nodes,
};
use super::{FormatTarget, format_tag};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node, NodeType};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::ComputedWhiteSpaceCollapseKind;

pub(super) struct BlockEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl<'a, 's, 'p> BlockEdit<'a, 's, 'p> {
    pub(super) fn new(
        scope: &'a mut v8::PinScope<'s, 'p>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        bookmarks: &'a mut [SelectionBookmark; 2],
    ) -> Self {
        Self {
            scope,
            runtime_ptr,
            document,
            host,
            bookmarks,
        }
    }

    pub(super) fn apply(
        &mut self,
        targets: Vec<FormatTarget>,
        caret: Boundary,
        collapsed: bool,
        tag: &str,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<bool> {
        if targets.is_empty()
            && collapsed
            && self.dom().first_child(caret.container).is_none()
            && self.dom().node(caret.container).is_some_and(|node| {
                node.is_element()
                    && !requires_phrasing_content(node)
                    && !requires_structural_children(node)
                    && (!node.is_html_element_named("dl") || matches!(tag, "dd" | "dt"))
            })
        {
            let block = self.new_element(tag);
            self.insert(block, caret.container, None)?;
            self.ensure_allowed_parent(block, tag)?;
            let placeholder = self.new_element("br");
            self.insert(placeholder, block, None)?;
            *self.bookmarks = [SelectionBookmark::Point(Boundary {
                container: block,
                offset: 0,
            }); 2];
            return Some(true);
        }

        let mut changed = self.fold_empty_blocks(&targets)?;
        let mut previous = None;
        for target in targets {
            let block = match target {
                FormatTarget::Block(node, bounds) => {
                    if self.dom().parent_node(node).is_none() {
                        continue;
                    }
                    if format_tag(self.dom(), node) == Some(tag) {
                        node
                    } else {
                        changed = true;
                        self.reformat_block(node, bounds, tag)?
                    }
                }
                FormatTarget::Siblings(nodes) => {
                    if !nodes.iter().any(|&node| self.visible(node)) {
                        continue;
                    }
                    let Some(block) = self.wrap_siblings(&nodes, tag, is_editable)? else {
                        continue;
                    };
                    changed = true;
                    block
                }
            };
            if !matches!(tag, "p" | "div" | "dd" | "dt")
                && let Some(last) = previous
                && self.dom().next_sibling(last) == Some(block)
                && [last, block]
                    .into_iter()
                    .all(|node| self.has_no_attributes(node))
            {
                self.merge(last, block)?;
                changed = true;
            } else {
                previous = Some(block);
            }
        }
        Some(changed)
    }

    fn fold_empty_blocks(&mut self, targets: &[FormatTarget]) -> Option<bool> {
        let mut leading = Vec::new();
        let mut changed = false;
        for target in targets {
            let FormatTarget::Block(node, [None, None]) = *target else {
                leading.clear();
                continue;
            };
            if leading
                .last()
                .is_some_and(|&last| self.dom().next_sibling(last) != Some(node))
            {
                leading.clear();
            }
            if self.is_empty_paragraph(node) {
                leading.push(node);
                continue;
            }

            // A selected blank paragraph with collapsed whitespace can share the
            // following line. Preserve its text nodes and active range boundaries.
            let first = self.dom().first_child(node);
            for blank in leading.drain(..) {
                let children = self.dom().child_nodes(blank)?;
                let offset = first.map_or_else(
                    || self.dom().child_handles(node).count(),
                    |first| self.dom().child_index(node, first).unwrap_or_default(),
                ) as u32;
                let count = children.len() as u32;
                self.move_nodes(children, node, first)?;
                self.remove(blank)?;
                self.follow_removed(
                    blank,
                    Boundary {
                        container: node,
                        offset,
                    },
                    count,
                );
                changed = true;
            }
        }
        Some(changed)
    }

    fn is_empty_paragraph(&self, handle: DomHandle) -> bool {
        let runtime = unsafe { &*self.runtime_ptr };
        let dom = runtime.dom_host();
        matches!(format_tag(dom, handle), Some("p" | "div"))
            && self.has_no_attributes(handle)
            && white_space(runtime, handle) == ComputedWhiteSpaceCollapseKind::Collapse
            && dom.child_handles(handle).all(|child| {
                dom.node(child).is_some_and(|node| {
                    node.node_type() == NodeType::Comment
                        || (node.node_type() == NodeType::Text
                            && node
                                .data_value()
                                .map(crate::dom::native::DomStringValue::from)
                                .is_some_and(|value| {
                                    value
                                        .utf16_units()
                                        .iter()
                                        .all(|unit| matches!(unit, 9 | 10 | 12 | 13 | 32))
                                }))
                })
            })
    }

    fn reformat_block(
        &mut self,
        block: DomHandle,
        [start, end]: [Option<Boundary>; 2],
        tag: &str,
    ) -> Option<DomHandle> {
        let (before, _) = node_edges(self.dom(), block)?;
        let parent = before.container;
        // Isolate the selected part using shallow clones and state-preserving moves.
        // Splitting the trailing edge first keeps the leading boundary valid.
        if let Some(end) = end {
            self.split_at(end, parent)?;
        }
        let start = self.split_at(start.unwrap_or(before), parent)?;
        let selected = self.child_at(start)?;
        if end.is_some() {
            self.trim_trailing_break(selected)?;
        }
        if selected != block {
            self.trim_trailing_break(block)?;
        }
        let replacement = copy_editing_element(
            unsafe { &mut *self.runtime_ptr },
            self.document,
            selected,
            tag,
            false,
        )?;
        let children = self.dom().child_nodes(selected)?;
        self.insert(replacement, parent, Some(selected))?;
        self.move_nodes(children, replacement, None)?;
        self.remove(selected)?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_replaced_node(selected, replacement);
        }
        self.ensure_allowed_parent(replacement, tag)?;
        Some(replacement)
    }

    fn wrap_siblings(
        &mut self,
        nodes: &[DomHandle],
        tag: &str,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<Option<DomHandle>> {
        let mut first = *nodes.first()?;
        let mut last = *nodes.last()?;
        let mut parent = self.dom().parent_node(first)?;
        if self.dom().parent_node(last) != Some(parent) {
            return Some(None);
        }
        while parent != self.host
            && self
                .dom()
                .node(parent)
                .is_some_and(requires_phrasing_content)
            && format_tag(self.dom(), parent).is_none()
        {
            // Keep the selected part of an inline ancestor with its contents.
            let outer = self.dom().parent_node(parent)?;
            let (_, end) = node_edges(self.dom(), last)?;
            self.split_at(end, outer)?;
            let (start, _) = node_edges(self.dom(), first)?;
            let start = self.split_at(start, outer)?;
            first = self.child_at(start)?;
            last = first;
            parent = outer;
        }
        if !is_editable(unsafe { &*self.runtime_ptr }, parent)
            || self
                .dom()
                .node(parent)
                .is_some_and(requires_structural_children)
        {
            return Some(None);
        }
        let nodes = std::iter::successors(Some(first), |&node| self.dom().next_sibling(node))
            .take_while(|&node| node != last)
            .chain([last])
            .collect::<Vec<_>>();
        let dom = self.dom();
        let split_container = parent != self.host
            && dom.is_html_element_named(parent, "div")
            && self.has_no_attributes(parent)
            && dom
                .child_handles(parent)
                .take_while(|&child| child != first)
                .chain(std::iter::successors(dom.next_sibling(last), |&child| {
                    dom.next_sibling(child)
                }))
                .any(|child| dom.node(child).is_some_and(is_prohibited_paragraph_child));
        let wrapper = self.new_element(tag);
        self.insert(wrapper, parent, Some(first))?;
        self.move_nodes(nodes, wrapper, None)?;
        self.trim_trailing_break(wrapper)?;
        if split_container {
            self.lift_from_parent(wrapper, parent)?;
        }
        self.ensure_allowed_parent(wrapper, tag)?;
        Some(Some(wrapper))
    }

    fn split_at(&mut self, mut point: Boundary, parent: DomHandle) -> Option<Boundary> {
        while point.container != parent {
            let container = point.container;
            let dom = self.dom();
            let node = dom.node(container)?;
            let (before, after) = node_edges(dom, container)?;
            let length = editing_boundary_length(dom, node, container) as u32;
            point = if point.offset == 0 {
                before
            } else if point.offset == length {
                after
            } else {
                node.as_element()?;
                let following = dom
                    .child_handles(container)
                    .skip(point.offset as usize)
                    .collect::<Vec<_>>();
                let reference = dom.next_sibling(container);
                let runtime = unsafe { &mut *self.runtime_ptr };
                let continuation =
                    runtime.clone_node(self.scope, self.runtime_ptr, container, false)?;
                runtime.dom_host_mut().remove_attribute(continuation, "id");
                self.insert(continuation, before.container, reference)?;
                self.move_nodes(following, continuation, None)?;
                after
            };
        }
        Some(point)
    }

    fn ensure_allowed_parent(&mut self, block: DomHandle, tag: &str) -> Option<()> {
        let mut parent = self.dom().parent_node(block)?;
        while parent != self.host
            && (self
                .dom()
                .node(parent)
                .is_some_and(requires_phrasing_content)
                || (self.dom().is_html_element_named(parent, "dl") && !matches!(tag, "dd" | "dt")))
        {
            self.lift_from_parent(block, parent)?;
            parent = self.dom().parent_node(block)?;
        }
        if matches!(tag, "dd" | "dt") && !self.dom().is_html_element_named(parent, "dl") {
            let adjacent = self.dom().node(block)?.prev_sibling().filter(|&node| {
                self.dom().is_html_element_named(node, "dl") && self.has_no_attributes(node)
            });
            let list = if let Some(list) = adjacent {
                list
            } else {
                let list = self.new_element("dl");
                self.insert(list, parent, Some(block))?;
                list
            };
            self.move_nodes([block], list, None)?;
        }
        Some(())
    }

    fn lift_from_parent(&mut self, block: DomHandle, parent: DomHandle) -> Option<()> {
        let outer = self.dom().parent_node(parent)?;
        let reference = if self.dom().first_child(parent) == Some(block) {
            Some(parent)
        } else {
            let (_, end) = node_edges(self.dom(), block)?;
            let position = self.split_at(end, outer)?;
            self.child_at(position)
        };
        self.move_nodes([block], outer, reference)?;
        if self.dom().first_child(parent).is_none() {
            let (destination, _) = node_edges(self.dom(), block)?;
            self.remove(parent)?;
            self.follow_removed(parent, destination, 1);
        }
        Some(())
    }

    fn merge(&mut self, left: DomHandle, right: DomHandle) -> Option<()> {
        let children = self.dom().child_nodes(right)?;
        if self
            .dom()
            .child_handles(left)
            .last()
            .is_some_and(|node| !self.dom().is_html_element_named(node, "br"))
            && children
                .first()
                .is_some_and(|&node| !self.dom().is_html_element_named(node, "br"))
        {
            let line_break = self.new_element("br");
            self.insert(line_break, left, None)?;
        }
        let destination = Boundary {
            container: left,
            offset: self.dom().child_handles(left).count() as u32,
        };
        let count = children.len() as u32;
        self.move_nodes(children, left, None)?;
        self.remove(right)?;
        self.follow_removed(right, destination, count);
        Some(())
    }

    fn trim_trailing_break(&mut self, block: DomHandle) -> Option<()> {
        let mut container = block;
        let mut has_content = false;
        while let Some(last) = self.dom().child_handles(container).last() {
            has_content |= self
                .dom()
                .child_handles(container)
                .take_while(|&node| node != last)
                .any(|node| self.visible(node) && !self.dom().is_html_element_named(node, "br"));
            if has_content
                && self.dom().is_html_element_named(last, "br")
                && !self
                    .dom()
                    .node(last)?
                    .prev_sibling()
                    .is_some_and(|node| self.dom().is_html_element_named(node, "br"))
            {
                let (destination, _) = node_edges(self.dom(), last)?;
                self.remove(last)?;
                self.follow_removed(last, destination, 0);
                break;
            }
            if !is_inline_node(unsafe { &*self.runtime_ptr }, last) {
                break;
            }
            container = last;
        }
        Some(())
    }

    fn child_at(&self, boundary: Boundary) -> Option<DomHandle> {
        self.dom()
            .child_handles(boundary.container)
            .nth(boundary.offset as usize)
    }

    fn follow_removed(&mut self, node: DomHandle, destination: Boundary, count: u32) {
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, after) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(dom, node, destination, count, after);
        }
    }

    fn has_no_attributes(&self, handle: DomHandle) -> bool {
        self.dom()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.attributes().is_empty())
    }

    fn visible(&self, handle: DomHandle) -> bool {
        let runtime = unsafe { &*self.runtime_ptr };
        runtime
            .dom_host()
            .node(handle)
            .is_some_and(|node| visible_content(runtime, handle, node))
    }

    fn new_element(&mut self, tag: &str) -> DomHandle {
        create_editing_element(unsafe { &mut *self.runtime_ptr }, self.document, tag)
    }

    fn insert(
        &mut self,
        node: DomHandle,
        parent: DomHandle,
        before: Option<DomHandle>,
    ) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                node,
                before,
            )
            .then_some(())
    }

    fn move_nodes(
        &mut self,
        nodes: impl IntoIterator<Item = DomHandle>,
        parent: DomHandle,
        before: Option<DomHandle>,
    ) -> Option<()> {
        move_editing_nodes(self.scope, self.runtime_ptr, nodes, parent, before)
    }

    fn remove(&mut self, node: DomHandle) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        unsafe { &mut *self.runtime_ptr }
            .remove_child_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                node,
            )
            .then_some(())
    }

    fn dom(&self) -> &DomHost {
        unsafe { &*self.runtime_ptr }.dom_host()
    }
}

fn requires_structural_children(node: &Node) -> bool {
    node.namespace() == Some(crate::native_bridge::document::XHTML_NS)
        && matches!(
            node.local_name(),
            Some("colgroup" | "dir" | "ol" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "ul")
        )
}
