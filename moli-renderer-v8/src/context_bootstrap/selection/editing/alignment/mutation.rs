use super::super::block_selection::{
    block_bounds_including_table_groups, is_inline_node, node_edges, selection_overlap,
    visible_content,
};
use super::super::bookmarks::SelectionBookmark;
use super::super::horizontal_rule::requires_phrasing_content;
use super::super::line_break::collapsed_prefix;
use super::super::{copy_editing_element, create_editing_element, move_editing_nodes};
use super::{EditingAlignment, alignment_at};
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Node};
use crate::native_bridge::element::{
    StyleObservation, raw_inline_style_property_value, set_style_property_from_object,
    style_for_element_handle,
};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};
use moli_css_parse::parse_declaration_block;

fn can_wrap_in_div(node: &Node) -> bool {
    node.namespace() != Some(XHTML_NS)
        || !matches!(
            node.local_name(),
            Some(
                "body"
                    | "caption"
                    | "col"
                    | "colgroup"
                    | "dd"
                    | "dt"
                    | "frame"
                    | "frameset"
                    | "head"
                    | "html"
                    | "li"
                    | "tbody"
                    | "td"
                    | "tfoot"
                    | "th"
                    | "thead"
                    | "tr"
            )
        )
}

fn can_wrap_children_in_div(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && !requires_phrasing_content(node)
        && !matches!(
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
        )
}

pub(super) struct AlignmentEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl<'a, 's, 'p> AlignmentEdit<'a, 's, 'p> {
    pub(super) fn new(
        scope: &'a mut v8::PinScope<'s, 'p>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        bookmarks: &'a mut [SelectionBookmark; 2],
    ) -> Self {
        Self {
            scope,
            runtime_ptr,
            document,
            bookmarks,
        }
    }

    pub(super) fn apply(
        &mut self,
        host: DomHandle,
        bounds: [Boundary; 2],
        alignment: EditingAlignment,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<bool> {
        let mut resets = Vec::new();
        let mut pending = self.dom().child_handles_reversed(host).collect::<Vec<_>>();
        while let Some(handle) = pending.pop() {
            let Some(cuts) = selection_overlap(self.dom(), handle, bounds)? else {
                continue;
            };
            if !is_editable(self.runtime(), handle) {
                continue;
            }
            let Some(element) = self.dom().node(handle)?.as_element() else {
                continue;
            };
            if cuts.iter().all(Option::is_none)
                && (element.attribute_ns("", "align").is_some()
                    || element.is_html_element("center")
                    || raw_inline_style_property_value(self.runtime(), handle, "text-align")
                        .is_some())
            {
                resets.push(handle);
            }
            pending.extend(self.dom().child_handles_reversed(handle));
        }

        if let [handle] = resets.as_slice()
            && node_edges(self.dom(), *handle) == Some((bounds[0], bounds[1]))
            && self.dom().is_html_element_named(*handle, "div")
            && matches!(
                raw_inline_style_property_value(self.runtime(), *handle, "text-align").as_deref(),
                Some("left" | "center" | "right" | "justify")
            )
            && self
                .dom()
                .child_handles(*handle)
                .all(|child| is_inline_node(self.runtime(), child))
        {
            // Keep the existing block and its selection when changing alignment.
            self.set_alignment_style(*handle, alignment.css_value())?;
            return Some(false);
        }

        let mut changed_tree = false;
        let bounds = if resets.is_empty() {
            bounds
        } else {
            for handle in resets {
                changed_tree |= self.clear_alignment(handle)?;
            }
            let start = self.bookmarks[0].resolve(self.dom())?;
            let end = self.bookmarks[1].resolve(self.dom())?;
            block_bounds_including_table_groups(self.runtime(), host, [start, end])?
        };
        let groups = self.groups(host, bounds, alignment, is_editable)?;
        for nodes in groups {
            if nodes
                .iter()
                .any(|&node| self.visible(node) && is_editable(self.runtime(), node))
            {
                self.wrap(nodes, alignment, is_editable)?;
                changed_tree = true;
            }
        }
        Some(changed_tree)
    }

    fn clear_alignment(&mut self, handle: DomHandle) -> Option<bool> {
        if self.dom().has_attribute_ns(handle, None, "align") {
            self.remove_attribute(handle, "align")?;
        }
        if raw_inline_style_property_value(self.runtime(), handle, "text-align").is_some() {
            self.set_alignment_style(handle, "")?;
        }
        if self
            .dom()
            .get_attribute_ns(handle, Some(""), "style")
            .as_deref()
            == Some("")
        {
            self.remove_attribute(handle, "style")?;
        }

        let element = self.dom().node(handle)?.as_element()?;
        let center = element.is_html_element("center");
        if (center || element.is_html_element("div") || element.is_html_element("span"))
            && element.attributes().is_empty()
        {
            self.unwrap_alignment_element(handle)?;
        } else if center {
            let (position, _) = node_edges(self.dom(), handle)?;
            let div = copy_editing_element(
                unsafe { &mut *self.runtime_ptr },
                self.document,
                handle,
                "div",
                false,
            )?;
            self.insert(div, position.container, Some(handle))?;
            let children = self.dom().child_nodes(handle)?;
            move_editing_nodes(self.scope, self.runtime_ptr, children, div, None)?;
            self.remove(handle)?;
            for bookmark in &mut *self.bookmarks {
                bookmark.follow_replaced_node(handle, div);
            }
        } else {
            return Some(false);
        }
        Some(true)
    }

    fn unwrap_alignment_element(&mut self, handle: DomHandle) -> Option<()> {
        if self.visible(handle) && !is_inline_node(self.runtime(), handle) {
            let parent = self.dom().parent_node(handle)?;
            let before = self.dom().node(handle)?.prev_sibling();
            let after = self.dom().next_sibling(handle);
            let first = self
                .dom()
                .child_handles(handle)
                .find(|&node| self.visible(node));
            let last = self
                .dom()
                .child_handles_reversed(handle)
                .find(|&node| self.visible(node));
            self.join_inline_runs(parent, before, first, Some(handle))?;
            self.join_inline_runs(parent, last, after, after)?;
        }
        let (destination, _) = node_edges(self.dom(), handle)?;
        self.move_contents_and_remove(handle, destination, Some(handle))
    }

    fn groups(
        &self,
        host: DomHandle,
        bounds: [Boundary; 2],
        alignment: EditingAlignment,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<Vec<Vec<DomHandle>>> {
        let dom = self.dom();
        let mut styles = StyleObservation::new(self.runtime());
        let mut groups: Vec<Vec<DomHandle>> = Vec::new();
        let mut pending = dom.child_handles_reversed(host).collect::<Vec<_>>();
        while let Some(handle) = pending.pop() {
            let Some(cuts) = selection_overlap(dom, handle, bounds)? else {
                continue;
            };
            let parent = dom.parent_node(handle)?;
            let node = dom.node(handle)?;
            let editable = is_editable(self.runtime(), handle);
            let protected_inline = !editable
                && is_editable(self.runtime(), parent)
                && node.as_element().is_some_and(|element| {
                    element.content_editable_state() == ContentEditableState::False
                })
                && is_inline_node(self.runtime(), handle);
            if cuts.iter().all(Option::is_none)
                && (editable || protected_inline)
                && can_wrap_in_div(node)
                && can_wrap_children_in_div(dom.node(parent)?)
                && alignment_at(&mut styles, handle) != alignment
            {
                if let Some(group) = groups.last_mut()
                    && group.last().and_then(|&last| dom.next_sibling(last)) == Some(handle)
                {
                    group.push(handle);
                } else {
                    groups.push(vec![handle]);
                }
            } else if editable && visible_content(self.runtime(), handle, node) {
                pending.extend(dom.child_handles_reversed(handle));
            }
        }
        Some(groups)
    }

    fn wrap(
        &mut self,
        nodes: Vec<DomHandle>,
        alignment: EditingAlignment,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<()> {
        let first = *nodes.first()?;
        let last = *nodes.last()?;
        let mut leading = Vec::new();
        let mut trailing = Vec::new();
        let before_block = !is_inline_node(self.runtime(), first);
        let after_block =
            !is_inline_node(self.runtime(), last) || self.dom().is_html_element_named(last, "br");
        let mut previous = self.dom().node(first)?.prev_sibling();
        while let Some(node) = previous {
            if !is_editable(self.runtime(), node) || !self.invisible_sibling(node, before_block) {
                break;
            }
            leading.push(node);
            previous = self.dom().node(node)?.prev_sibling();
        }
        let mut next = self.dom().next_sibling(last);
        while let Some(node) = next {
            if !is_editable(self.runtime(), node) || !self.invisible_sibling(node, after_block) {
                break;
            }
            trailing.push(node);
            next = self.dom().next_sibling(node);
        }
        let first = leading.last().copied().unwrap_or(first);
        let (position, _) = node_edges(self.dom(), first)?;
        let first_visible = nodes.iter().copied().find(|&node| self.visible(node));
        let last_visible = nodes.iter().rev().copied().find(|&node| self.visible(node));
        let nodes = leading.into_iter().rev().chain(nodes).chain(trailing);
        let value = alignment.css_value();
        let reusable =
            |node| is_editable(self.runtime(), node) && self.is_alignment_wrapper(node, alignment);
        let previous = previous.filter(|&node| reusable(node));
        let next = next.filter(|&node| reusable(node));

        if let Some(previous) = previous {
            let last_child = self.dom().child_handles(previous).last();
            self.join_inline_runs(previous, last_child, first_visible, None)?;
            move_editing_nodes(self.scope, self.runtime_ptr, nodes, previous, None)?;
            if let Some(next) = next {
                let last_child = self.dom().child_handles(previous).last();
                let first_child = self.dom().first_child(next);
                self.join_inline_runs(previous, last_child, first_child, None)?;
                let destination = Boundary {
                    container: previous,
                    offset: self.dom().child_handles(previous).count() as u32,
                };
                self.move_contents_and_remove(next, destination, None)?;
            }
        } else if let Some(next) = next {
            let first_child = self.dom().first_child(next);
            let line_break = self.join_inline_runs(next, last_visible, first_child, first_child)?;
            move_editing_nodes(
                self.scope,
                self.runtime_ptr,
                nodes,
                next,
                line_break.or(first_child),
            )?;
        } else {
            let wrapper = self.create("div");
            self.set_alignment_style(wrapper, value)?;
            self.insert(wrapper, position.container, Some(first))?;
            move_editing_nodes(self.scope, self.runtime_ptr, nodes, wrapper, None)?;
        }
        Some(())
    }

    fn invisible_sibling(&self, handle: DomHandle, at_block_edge: bool) -> bool {
        !self.visible(handle)
            || at_block_edge
                && self.dom().parent_node(handle).is_some_and(|parent| {
                    self.dom()
                        .node(handle)
                        .and_then(|node| {
                            node.data_value()
                                .map(crate::dom::native::DomStringValue::from)
                        })
                        .is_some_and(|data| {
                            let units = data.utf16_units();
                            collapsed_prefix(self.runtime(), parent, &units) == units.len()
                        })
                })
    }

    fn is_alignment_wrapper(&self, handle: DomHandle, alignment: EditingAlignment) -> bool {
        let Some(element) = self.dom().node(handle).and_then(Node::as_element) else {
            return false;
        };
        let value = alignment.css_value();
        element.is_html_element("div")
            && !element.attributes().is_empty()
            && element.attributes().iter().all(|attr| {
                attr.namespace().is_empty()
                    && match attr.local_name() {
                        "align" => attr.value().eq_ignore_ascii_case(value),
                        "style" => {
                            let declarations = parse_declaration_block(attr.value());
                            declarations.len() == 1
                                && declarations
                                    .property_value("text-align")
                                    .is_some_and(|declared| declared.eq_ignore_ascii_case(value))
                        }
                        _ => false,
                    }
            })
    }

    fn join_inline_runs(
        &mut self,
        parent: DomHandle,
        left: Option<DomHandle>,
        right: Option<DomHandle>,
        reference: Option<DomHandle>,
    ) -> Option<Option<DomHandle>> {
        if let (Some(left), Some(right)) = (left, right)
            && !self.dom().is_html_element_named(left, "br")
            && !self.dom().is_html_element_named(right, "br")
            && is_inline_node(self.runtime(), left)
            && is_inline_node(self.runtime(), right)
        {
            let line_break = self.create("br");
            self.insert(line_break, parent, reference)?;
            return Some(Some(line_break));
        }
        Some(None)
    }

    fn move_contents_and_remove(
        &mut self,
        handle: DomHandle,
        destination: Boundary,
        reference: Option<DomHandle>,
    ) -> Option<()> {
        let children = self.dom().child_nodes(handle)?;
        let count = children.len() as u32;
        move_editing_nodes(
            self.scope,
            self.runtime_ptr,
            children,
            destination.container,
            reference,
        )?;
        self.remove(handle)?;
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, after) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(dom, handle, destination, count, after);
        }
        Some(())
    }

    fn visible(&self, handle: DomHandle) -> bool {
        self.dom()
            .node(handle)
            .is_some_and(|node| visible_content(self.runtime(), handle, node))
    }

    fn remove_attribute(&mut self, handle: DomHandle, name: &str) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .remove_attribute_ns_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                handle,
                None,
                name,
            )
            .then_some(())
    }

    fn set_alignment_style(&mut self, handle: DomHandle, value: &str) -> Option<()> {
        let style = style_for_element_handle(self.scope, self.runtime_ptr, handle)?;
        set_style_property_from_object(self.scope, style, "text-align", value, false);
        Some(())
    }

    fn create(&mut self, tag: &str) -> DomHandle {
        create_editing_element(unsafe { &mut *self.runtime_ptr }, self.document, tag)
    }

    fn insert(
        &mut self,
        node: DomHandle,
        parent: DomHandle,
        reference: Option<DomHandle>,
    ) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                parent,
                node,
                reference,
            )
            .then_some(())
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

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }
}
