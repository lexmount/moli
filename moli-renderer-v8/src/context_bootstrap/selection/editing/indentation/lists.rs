use super::super::is_prohibited_paragraph_child;
use super::super::list::EditingListKind;
use super::super::{block_selection::node_edges, boundary_order};
use super::{
    IndentationEdit, allows_list_item, ignorable_list_spacing, inline_declarations,
    is_description_item, is_space_text,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::DomHost;
use crate::native_bridge::SelectionBoundarySnapshot as Boundary;
use crate::native_bridge::element::ComputedStyleRead;
use style::moli_declaration_block::{ParsedCssomProperty, with_detached_style_context};

impl IndentationEdit<'_, '_, '_> {
    pub(super) fn lift_first_item(&mut self, item: DomHandle) -> Option<()> {
        let list = self.dom().parent_node(item)?;
        if !self.editable(list) || !allows_list_item(self.dom(), list, item) {
            return Some(());
        }
        let mut spacing = self
            .dom()
            .child_handles(list)
            .take_while(|&node| node != item)
            .collect::<Vec<_>>();
        if !spacing
            .iter()
            .all(|&node| ignorable_list_spacing(self.runtime(), list, node))
        {
            return Some(());
        }
        let following = std::iter::successors(self.dom().next_sibling(item), |&node| {
            self.dom().next_sibling(node)
        });
        if following
            .clone()
            .all(|node| ignorable_list_spacing(self.runtime(), list, node))
        {
            spacing.extend(following);
        }
        for node in spacing {
            self.remove_at_boundary(node)?;
        }
        // The lifted item provides the same block boundary as a single
        // preceding line break.
        if let Some(br) = self.previous_visible_sibling(list)
            && self.is_redundant_break(br)
        {
            self.remove_at_boundary(br)?;
        }
        self.outdent_list_items(list, &[item])
    }

    pub(super) fn outdent_list_items(
        &mut self,
        list: DomHandle,
        items: &[DomHandle],
    ) -> Option<()> {
        if self.editable(list) {
            let colors = self.list_item_colors(list, items);
            self.lift_siblings(items)?;
            // Items lifted into an outer list retain their list semantics.
            for &item in items {
                self.fix_list_child(item)?;
            }
            self.restore_list_item_colors(colors)?;
        }
        Some(())
    }

    pub(super) fn merge_list_items(&mut self, [left, right]: [DomHandle; 2]) -> Option<()> {
        if !self.editable(left)
            || !self.editable(right)
            || self.dom().next_sibling(left) != Some(right)
        {
            return Some(());
        }
        // Backspace removes the second marker while preserving its line.
        if self
            .last_visible_child(left)
            .is_some_and(|tail| self.inline(tail) && !self.is_break(tail))
            && self
                .first_visible_child(right)
                .is_some_and(|head| self.inline(head))
        {
            let br = self.create("br");
            self.insert(br, left, None)?;
        }
        self.move_contents_and_remove(right, left, None)
    }

    pub(super) fn list_item_with_selected_tail(
        &self,
        [start, end]: [Boundary; 2],
    ) -> Option<DomHandle> {
        let dom = self.dom();
        let item = std::iter::successors(Some(start.container), |&node| dom.parent_node(node))
            .take_while(|&node| self.editable(node))
            .find(|&node| dom.is_html_element_named(node, "li"))?;
        let (before_item, after_item) = node_edges(dom, item)?;
        list_tag(dom, before_item.container)?;
        let last_list = dom
            .child_handles_reversed(item)
            .find(|&node| list_tag(dom, node).is_some())?;
        let (_, after_list) = node_edges(dom, last_list)?;
        // The selected text follows the nested lists of the same item.
        // Indent that item with its sublists intact.
        (boundary_order(dom, after_list, start)?.is_le()
            && boundary_order(dom, end, after_item)?.is_le())
        .then_some(item)
    }

    pub(super) fn normalize_sublists(&mut self, item: DomHandle) -> Option<()> {
        if !self.dom().is_html_element_named(item, "li") || !self.editable(item) {
            return Some(());
        }
        let parent = self.dom().parent_node(item)?;
        if list_tag(self.dom(), parent).is_none() || !self.editable(parent) {
            return Some(());
        }
        let children = self.dom().child_nodes(item)?;
        let Some(first_list) = children
            .iter()
            .position(|&node| list_tag(self.dom(), node).is_some())
        else {
            return Some(());
        };
        if children[first_list..]
            .iter()
            .any(|&node| !self.editable(node))
        {
            return Some(());
        }
        let mut continuation = None;
        for &child in children[first_list..].iter().rev() {
            if list_tag(self.dom(), child).is_some()
                || continuation.is_none() && self.dom().node(child).is_some_and(is_space_text)
            {
                self.move_children_preserving_ranges(
                    item,
                    &[child],
                    parent,
                    self.dom().next_sibling(item),
                    false,
                )?;
                continuation = None;
            } else {
                let next_item = if let Some(next_item) = continuation {
                    next_item
                } else {
                    let next_item = self.create("li");
                    self.insert(next_item, parent, self.dom().next_sibling(item))?;
                    continuation = Some(next_item);
                    next_item
                };
                self.move_children_preserving_ranges(
                    item,
                    &[child],
                    next_item,
                    self.dom().first_child(next_item),
                    false,
                )?;
            }
        }
        Some(())
    }

    pub(super) fn remove_list(&mut self, node: DomHandle) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        for name in ["reversed", "start", "type"] {
            if self.dom().has_attribute_ns(node, None, name) {
                self.remove_attribute(node, name)?;
            }
        }
        let children = self.dom().child_nodes(node)?;
        let colors = self.list_item_colors(node, &children);
        let element = self.dom().node(node)?.as_element()?;
        if list_tag(self.dom(), parent).is_none() && !element.attributes().is_empty() {
            self.replace(node, "div")?;
        } else {
            self.unwrap(node)?;
        }
        for child in children {
            self.fix_list_child(child)?;
        }
        self.restore_list_item_colors(colors)?;
        Some(())
    }

    pub(super) fn list_item_colors(
        &self,
        list: DomHandle,
        nodes: &[DomHandle],
    ) -> Vec<(DomHandle, String)> {
        let Some(parent) = self.dom().parent_node(list) else {
            return Vec::new();
        };
        if !self.editable(parent) || self.color(list) == self.color(parent) {
            return Vec::new();
        }
        nodes
            .iter()
            .copied()
            .filter(|&item| self.editable(item) && self.dom().is_html_element_named(item, "li"))
            .map(|item| (item, self.color(item)))
            .collect()
    }

    pub(super) fn restore_list_item_colors(
        &mut self,
        colors: Vec<(DomHandle, String)>,
    ) -> Option<()> {
        for (item, color) in colors {
            if !self.editable(item) || color.is_empty() || self.color(item) == color {
                continue;
            }
            let children = self.dom().child_nodes(item)?;
            if children.is_empty() || children.iter().any(|&child| !self.inline(child)) {
                let mut declarations = inline_declarations(self.dom().node(item)?);
                let property = with_detached_style_context(|context| {
                    ParsedCssomProperty::parse("color", &color, false, context)
                })?;
                declarations.set_parsed_property(property);
                self.set_attribute(item, "style", &declarations.css_text())?;
            } else {
                // Match the formatting mode used by the editing commands.
                let opaque_color = moli_css_parse::parse_css_color_to_srgb_bytes(&color);
                let (tag, property, value) = if !self.css_styling_enabled()
                    && let Some([red, green, blue, 255]) = opaque_color
                {
                    ("font", "color", format!("#{red:02x}{green:02x}{blue:02x}"))
                } else {
                    ("span", "style", format!("color: {color};"))
                };
                let wrapper = self.create(tag);
                self.insert(wrapper, item, children.first().copied())?;
                self.set_attribute(wrapper, property, &value)?;
                self.move_nodes(children, wrapper, None)?;
            }
        }
        Some(())
    }

    fn color(&self, node: DomHandle) -> String {
        ComputedStyleRead::new(self.runtime(), node).property("color")
    }

    pub(super) fn fix_list_child(&mut self, item: DomHandle) -> Option<()> {
        if !self.editable(item)
            || (!self.dom().is_html_element_named(item, "li")
                && !is_description_item(self.dom(), item))
        {
            return Some(());
        }
        let parent = self.dom().parent_node(item)?;
        let list = std::iter::successors(Some(parent), |&node| self.dom().parent_node(node))
            .take_while(|&node| node == self.host || self.editable(node))
            .find(|&node| allows_list_item(self.dom(), node, item));
        if let Some(list) = list {
            while self.dom().parent_node(item) != Some(list) {
                self.lift_siblings(&[item])?;
            }
        } else {
            let tag = self
                .dom()
                .node(self.document)?
                .as_document()?
                .paragraph_separator()
                .tag_name();
            let block = self.replace(item, tag)?;
            let children = self.dom().child_nodes(block)?;
            for child in children {
                if self
                    .dom()
                    .node(child)
                    .is_some_and(is_prohibited_paragraph_child)
                {
                    self.lift_siblings(&[child])?;
                }
            }
            if self.editable(block) && self.first_visible_child(block).is_none() {
                // An empty paragraph still needs a line for the caret.
                let placeholder = self.create("br");
                self.insert(placeholder, block, None)?;
            }
        }
        Some(())
    }
}

pub(super) fn list_tag(dom: &DomHost, node: DomHandle) -> Option<&'static str> {
    EditingListKind::at(dom, node).map(EditingListKind::tag_name)
}
