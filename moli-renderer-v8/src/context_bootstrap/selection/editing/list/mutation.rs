use std::collections::{HashMap, HashSet, VecDeque};

use super::super::block_selection::{block_bounds, is_inline_node, node_edges, visible_content};
use super::super::bookmarks::{SelectionBookmark, split_bookmarked_element};
use super::super::deletion::is_only_plain_div_line;
use super::super::horizontal_rule::requires_phrasing_content;
use super::super::indentation::{nest_indented_list, normalize_selected_sublists};
use super::super::inline_style::create_block_style_wrapper;
use super::super::line_break::allows_inline_editing_content;
use super::super::whitespace::is_collapsed_whitespace;
use super::super::{
    boundary_order, copy_editing_element, create_editing_element, fragment_insertion_point,
    move_editing_nodes,
};
use super::EditingListKind;
use super::selection::{list_item_for_content, selected_list_nodes};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node, NodeType};
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};
use crate::style_engine::ComputedDisplayKind;

#[derive(Clone, Copy)]
struct Position {
    parent: DomHandle,
    before: Option<DomHandle>,
}

const LIST_TEXT_STYLE_PROPERTIES: [&str; 5] = [
    "color",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
];

struct ListTextStyle {
    node: DomHandle,
    inherited_values: [String; LIST_TEXT_STYLE_PROPERTIES.len()],
}

pub(super) struct ListEdit<'a, 's, 'p, Editability> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    kind: EditingListKind,
    is_editable: &'a Editability,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl<Editability: Fn(&PageScriptHost, DomHandle) -> bool> ListEdit<'_, '_, '_, Editability> {
    pub(super) fn new<'a, 's, 'p>(
        scope: &'a mut v8::PinScope<'s, 'p>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        kind: EditingListKind,
        is_editable: &'a Editability,
        bookmarks: &'a mut [SelectionBookmark; 2],
    ) -> ListEdit<'a, 's, 'p, Editability> {
        ListEdit {
            scope,
            runtime_ptr,
            document,
            host,
            kind,
            is_editable,
            bookmarks,
        }
    }

    pub(super) fn apply(
        &mut self,
        mut nodes: Vec<DomHandle>,
        mut selection: [Boundary; 2],
        disable: bool,
    ) -> Option<bool> {
        let text_styles = if disable {
            Vec::new()
        } else {
            self.record_text_styles(&nodes)
        };
        let mut changed = !disable && self.split_inline_line_breaks(&nodes, selection)?;
        if selection[0] != selection[1] {
            // A caret edits one item with its trailing sublist. A range can
            // select individual lines at different nesting levels.
            let points = if disable {
                selection
            } else {
                self.conversion_bounds(selection)
            };
            changed |= normalize_selected_sublists(
                self.scope,
                self.runtime_ptr,
                self.document,
                self.host,
                self.is_editable,
                self.bookmarks,
                points,
            )?;
        }
        if changed {
            let start = self.bookmarks[0].resolve(self.dom())?;
            selection = [
                start,
                if selection[0] == selection[1] {
                    start
                } else {
                    self.bookmarks[1].resolve(self.dom())?
                },
            ];
            nodes = selected_list_nodes(self.runtime(), self.host, selection, self.is_editable)?;
        }
        changed |= !disable && self.convert_selected_sublists(&nodes, selection)?;
        let (item_contents, blocks): (Vec<_>, Vec<_>) = nodes.into_iter().partition(|&node| {
            self.editable(node) && list_item_for_content(self.dom(), self.host, node).is_some()
        });
        let mut lists_to_merge = Vec::new();
        changed |= self.apply_blocks(blocks, disable, &mut lists_to_merge)?;

        // A range crossing a nested list can include only part of its
        // enclosing item. Descendant edits may split that item, so resolve
        // the owners of the selected text after moving the sublists.
        let mut seen = HashSet::new();
        let items = item_contents
            .into_iter()
            .filter_map(|node| list_item_for_content(self.dom(), self.host, node))
            .filter(|&item| seen.insert(item))
            .collect();
        changed |= self.apply_blocks(items, disable, &mut lists_to_merge)?;
        if changed {
            // Restore formatting lost during conversion before joining a
            // neighboring list. Plain lines inherit the destination's style.
            self.restore_text_styles(text_styles)?;
        }
        for list in lists_to_merge {
            if self.dom().parent_node(list).is_some() {
                changed |= self.merge_neighbors(list)?;
            }
        }
        Some(changed)
    }

    fn conversion_bounds(&self, selection: [Boundary; 2]) -> [Boundary; 2] {
        let dom = self.dom();
        // When the selection stays in one item and includes its own text,
        // convert that item as a unit. Only split its enclosing items.
        for point in selection {
            if let Some(item) = list_item_for_content(dom, self.host, point.container)
                && selection
                    .iter()
                    .all(|p| dom.dom().contains(item, p.container))
                && let Some((before, after)) = node_edges(dom, item)
            {
                return [before, after];
            }
        }
        selection
    }

    fn record_text_styles(&self, roots: &[DomHandle]) -> Vec<ListTextStyle> {
        let dom = self.dom();
        let mut pending = roots.iter().rev().copied().collect::<Vec<_>>();
        let mut parent_styles = HashMap::new();
        let mut styles = Vec::new();
        while let Some(node) = pending.pop() {
            let Some(data) = dom.node(node) else {
                continue;
            };
            if !self.editable(node) || !visible_content(self.runtime(), node, data) {
                continue;
            }
            if matches!(data.node_type(), NodeType::Text | NodeType::CDataSection) {
                let Some(parent) = self.text_style_parent(node) else {
                    continue;
                };
                let values = parent_styles.entry(parent).or_insert_with(|| {
                    let read = ComputedStyleRead::new(self.runtime(), parent);
                    LIST_TEXT_STYLE_PROPERTIES.map(|property| read.property(property))
                });
                styles.push(ListTextStyle {
                    node,
                    inherited_values: values.clone(),
                });
            } else if data.is_element() {
                pending.extend(dom.child_handles_reversed(node));
            }
        }
        styles
    }

    fn text_style_parent(&self, text: DomHandle) -> Option<DomHandle> {
        let parent = self.dom().parent_node(text)?;
        self.dom()
            .node(parent)?
            .as_element()
            .is_some_and(allows_inline_editing_content)
            .then_some(parent)
    }

    fn restore_text_styles(&mut self, styles: Vec<ListTextStyle>) -> Option<()> {
        let mut styles = styles.into_iter().peekable();
        while let Some(ListTextStyle {
            node,
            inherited_values,
        }) = styles.next()
        {
            let Some(parent) = self.text_style_parent(node) else {
                continue;
            };
            if !self.editable(node) {
                continue;
            }
            let read = ComputedStyleRead::new(self.runtime(), parent);
            let changes = LIST_TEXT_STYLE_PROPERTIES
                .into_iter()
                .zip(&inherited_values)
                .filter(|&(property, value)| !value.is_empty() && read.property(property) != *value)
                .collect::<Vec<_>>();
            if changes.is_empty() {
                continue;
            }
            let mut run = vec![node];
            let mut next = self.dom().next_sibling(node);
            while styles.peek().is_some_and(|style| {
                Some(style.node) == next && style.inherited_values == inherited_values
            }) {
                let node = styles.next()?.node;
                run.push(node);
                next = self.dom().next_sibling(node);
            }
            // The text keeps its effective formatting even when its old
            // list loses the selector or declaration that supplied it.
            for (property, value) in changes {
                let position = self.before(node)?;
                let wrapper = create_block_style_wrapper(
                    unsafe { &mut *self.runtime_ptr },
                    self.document,
                    property,
                    value,
                    None,
                );
                self.insert(wrapper, position)?;
                self.move_children_preserving_ranges(
                    position.parent,
                    &run,
                    Position {
                        parent: wrapper,
                        before: None,
                    },
                    false,
                )?;
            }
        }
        Some(())
    }

    fn split_inline_line_breaks(
        &mut self,
        selected: &[DomHandle],
        selection: [Boundary; 2],
    ) -> Option<bool> {
        let dom = self.dom();
        let breaks = dom.elements_by_tag_name_ns(self.host, Some(XHTML_NS), "br", false);
        if breaks.is_empty() {
            return Some(false);
        }
        let [start, end] = block_bounds(self.runtime(), self.host, selection)?;
        let selected_blocks: HashSet<_> = selected
            .iter()
            .copied()
            .filter(|&node| !self.inline_formatting_wrapper(node))
            .collect();
        let breaks: Vec<_> = breaks
            .into_iter()
            .filter(|&line_break| {
                let Some((before, after)) = node_edges(dom, line_break) else {
                    return false;
                };
                boundary_order(dom, before, end).is_some_and(|order| order.is_le())
                    && boundary_order(dom, start, after).is_some_and(|order| order.is_le())
                    && self.inline_break_parent(line_break).is_some()
                    && self.editable(line_break)
                    && dom
                        .node(line_break)
                        .is_some_and(|node| visible_content(self.runtime(), line_break, node))
                    && list_item_for_content(dom, self.host, line_break).is_none()
                    && !std::iter::successors(Some(before.container), |&node| dom.parent_node(node))
                        .take_while(|&node| node != self.host)
                        .any(|node| selected_blocks.contains(&node))
            })
            .collect();

        // List item assembly groups siblings. Expose explicit breaks between
        // inline runs, splitting their formatting wrappers on either side.
        for &line_break in &breaks {
            while let Some(wrapper) = self.inline_break_parent(line_break) {
                let (before, after) = node_edges(self.dom(), line_break)?;
                let position = if before.offset == 0 {
                    self.before(wrapper)?
                } else {
                    let split = split_bookmarked_element(
                        self.scope,
                        self.runtime_ptr,
                        after,
                        self.bookmarks,
                    )?;
                    Position {
                        parent: split.container,
                        before: self
                            .dom()
                            .child_handles(split.container)
                            .nth(split.offset as usize),
                    }
                };
                self.move_nodes([line_break], position)?;
                self.remove_empty_container(wrapper, line_break, line_break)?;
            }
        }
        Some(!breaks.is_empty())
    }

    fn inline_break_parent(&self, line_break: DomHandle) -> Option<DomHandle> {
        let parent = self.dom().parent_node(line_break)?;
        let outer = self.dom().parent_node(parent)?;
        (parent != self.host
            && self.editable(parent)
            && self.editable(outer)
            && self.inline_formatting_wrapper(parent))
        .then_some(parent)
    }

    fn inline_formatting_wrapper(&self, node: DomHandle) -> bool {
        self.dom()
            .node(node)
            .is_some_and(|node| node.namespace() == Some(XHTML_NS))
            && ComputedStyleRead::new(self.runtime(), node)
                .rendered_style_facts()
                .is_some_and(|style| {
                    matches!(
                        style.display,
                        ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
                    )
                })
    }

    fn take_list_items(
        &self,
        parent: DomHandle,
        first: DomHandle,
        pending: &mut VecDeque<DomHandle>,
        disable: bool,
    ) -> Option<(EditingListKind, Vec<DomHandle>)> {
        let dom = self.dom();
        let kind = EditingListKind::at(dom, parent)?;
        let mut items = Vec::new();
        let mut has_item = false;
        // A selected sublist next to a selected item moves into the same
        // new list. A sublist selected on its own changes type in place.
        for node in std::iter::once(first).chain(pending.iter().copied()) {
            if items
                .last()
                .is_some_and(|&last| dom.next_sibling(last) != Some(node))
                || !self.editable(node)
            {
                break;
            }
            if dom.is_html_element_named(node, "li") {
                has_item = true;
            } else if disable
                || kind == self.kind
                || EditingListKind::at(dom, node).is_none()
                || dom.child_handles(node).any(|child| !self.editable(child))
            {
                break;
            }
            items.push(node);
        }
        if !has_item {
            return None;
        }
        pending.drain(..items.len() - 1);
        Some((kind, items))
    }

    fn apply_blocks(
        &mut self,
        nodes: Vec<DomHandle>,
        disable: bool,
        lists_to_merge: &mut Vec<DomHandle>,
    ) -> Option<bool> {
        let mut changed = false;
        let mut pending = VecDeque::from(nodes);
        while let Some(node) = pending.pop_front() {
            let Some(parent) = self.dom().parent_node(node) else {
                continue;
            };
            if let Some((parent_kind, items)) =
                self.take_list_items(parent, node, &mut pending, disable)
            {
                if disable {
                    self.unlist_items(parent, &items)?;
                    changed = true;
                } else if parent_kind == self.kind {
                    lists_to_merge.push(parent);
                } else {
                    let list = self.convert_items(parent, &items)?;
                    changed = true;
                    lists_to_merge.push(list);
                }
                continue;
            }
            if self.editable(node)
                && let Some(kind) = EditingListKind::at(self.dom(), node)
            {
                let children = self.dom().child_nodes(node)?;
                let all_editable = children.iter().all(|&child| self.editable(child));
                if disable
                    && all_editable
                    && children
                        .iter()
                        .any(|&child| EditingListKind::at(self.dom(), child).is_some())
                {
                    // Removing the outer list lifts each direct sublist one
                    // level without unlisting the items inside it.
                    self.unlist_items(node, &children)?;
                    changed = true;
                } else if disable || !all_editable {
                    for child in children.into_iter().rev() {
                        if self.dom().is_html_element_named(child, "li") {
                            pending.push_front(child);
                        }
                    }
                } else {
                    let list = if kind == self.kind {
                        node
                    } else {
                        changed = true;
                        self.replace(node, self.kind.tag_name(), self.before(node)?)?
                    };
                    lists_to_merge.push(list);
                }
            } else if !disable && self.editable(parent) {
                let mut line = vec![node];
                let mut paragraphs = self.is_paragraph(node);
                while let Some(&next) = pending.front() {
                    let last = *line.last()?;
                    if self.dom().next_sibling(last) != Some(next) {
                        break;
                    }
                    if self.inline(last) {
                        if self.dom().is_html_element_named(last, "br") || !self.inline(next) {
                            break;
                        }
                        paragraphs = false;
                    } else if !paragraphs
                        || !self.editable(next)
                        || !self.is_paragraph(next)
                        || self.inline(next)
                    {
                        break;
                    }
                    pending.pop_front();
                    line.push(next);
                }
                if line.iter().any(|&node| self.editable(node)) {
                    lists_to_merge.push(self.wrap_lines(&line, paragraphs)?);
                    changed = true;
                }
            }
        }
        Some(changed)
    }

    pub(super) fn keep_empty_container(&self, block: DomHandle) -> bool {
        let dom = self.dom();
        if !dom.is_html_element_named(block, "div") || !self.editable(block) || self.inline(block) {
            return false;
        }
        if let Some(first) = dom.first_child(block)
            && (!dom.is_html_element_named(first, "br")
                || dom.next_sibling(first).is_some()
                || !self.editable(first))
        {
            return false;
        }
        // Keep a blank line next to a compatible list in the normal
        // paragraph conversion path so it joins that list.
        self.adjacent_list(block, true).is_none() && self.adjacent_list(block, false).is_none()
    }

    pub(super) fn insert_empty_item(&mut self, point: Boundary) -> Option<DomHandle> {
        let (parent, offset) =
            fragment_insertion_point(self.runtime(), point.container, point.offset);
        let before = self.dom().child_handles(parent).nth(offset as usize);
        let list = self.create_at(self.kind.tag_name(), Position { parent, before })?;
        let item = self.create_at(
            "li",
            Position {
                parent: list,
                before: None,
            },
        )?;
        self.create_at(
            "br",
            Position {
                parent: item,
                before: None,
            },
        )?;
        self.place_new_list(list)?;
        self.merge_neighbors(list)?;
        Some(item)
    }

    fn is_paragraph(&self, node: DomHandle) -> bool {
        self.dom().node(node).is_some_and(|node| {
            node.namespace() == Some(XHTML_NS) && matches!(node.local_name(), Some("p" | "div"))
        })
    }

    fn wrap_lines(&mut self, nodes: &[DomHandle], paragraphs: bool) -> Option<DomHandle> {
        let first = *nodes.first()?;
        let preceding = self.dom().node(first)?.prev_sibling();
        let preceding_break = preceding.filter(|&node| {
            self.dom().is_html_element_named(node, "br")
                && self.editable(node)
                && self
                    .dom()
                    .node(node)
                    .and_then(Node::prev_sibling)
                    .is_some_and(|previous| {
                        self.inline(previous) && !self.dom().is_html_element_named(previous, "br")
                    })
        });
        let position = self.before(first)?;
        let list = self.new_element(self.kind.tag_name());
        // The first paragraph supplies the direction for all list markers.
        // Set it before insertion so adjacent lists keep their own direction.
        if paragraphs
            && let Some(direction) = self
                .dom()
                .node(first)?
                .as_element()?
                .attribute_ns_dom_string("", "dir")
        {
            let dom = unsafe { &mut *self.runtime_ptr }.dom_host_mut();
            if let Some(value) = direction.as_str() {
                dom.set_attribute(list, "dir", value);
            } else {
                dom.set_attribute_utf16_units(
                    list,
                    "dir",
                    direction.as_str_lossy(),
                    direction.utf16_units().into_owned(),
                );
            }
        }
        self.insert(list, position)?;
        let item_position = Position {
            parent: list,
            before: None,
        };
        if paragraphs {
            for &block in nodes {
                let item = self.copy_element(block, "li", false)?;
                unsafe { &mut *self.runtime_ptr }
                    .dom_host_mut()
                    .remove_attribute(item, "dir");
                self.replace_with(block, item, item_position)?;
                if self.dom().first_child(item).is_none() {
                    self.create_at(
                        "br",
                        Position {
                            parent: item,
                            before: None,
                        },
                    )?;
                }
            }
        } else {
            let item = self.create_at("li", item_position)?;
            self.move_children_preserving_ranges(
                position.parent,
                nodes,
                Position {
                    parent: item,
                    before: None,
                },
                false,
            )?;
            let last = *nodes.last()?;
            // The list item now supplies the line boundary. A lone break is
            // the editable placeholder for an empty item.
            if nodes.len() > 1
                && self.dom().is_html_element_named(last, "br")
                && self.editable(last)
            {
                self.remove_break(last)?;
            }
        }
        if let Some(br) = preceding_break {
            self.remove_break(br)?;
        }
        self.place_new_list(list)?;
        Some(list)
    }

    fn convert_items(&mut self, original: DomHandle, items: &[DomHandle]) -> Option<DomHandle> {
        let position = self.split_around(original, items)?;
        let list = self.create_at(self.kind.tag_name(), position)?;
        let removing_original = self.dom().child_handles(original).count() == items.len();
        self.move_children_preserving_ranges(
            original,
            items,
            Position {
                parent: list,
                before: None,
            },
            removing_original,
        )?;
        for &item in items {
            if EditingListKind::at(self.dom(), item) == Some(self.kind.opposite()) {
                self.replace(item, self.kind.tag_name(), self.before(item)?)?;
            }
        }
        self.remove_empty_container(original, list, list)?;
        Some(list)
    }

    fn convert_selected_sublists(
        &mut self,
        nodes: &[DomHandle],
        [start, end]: [Boundary; 2],
    ) -> Option<bool> {
        if start == end {
            return Some(false);
        }
        let other = self.kind.opposite().tag_name();
        let dom = self.dom();
        // Block extension selects an item as a unit. Its sublists can
        // contain unselected lines, so check the original selection too.
        let lists = nodes
            .iter()
            .flat_map(|&node| dom.elements_by_tag_name_ns(node, Some(XHTML_NS), other, false))
            .filter(|&list| {
                self.editable(list)
                    && dom.child_handles(list).all(|child| self.editable(child))
                    && dom.first_child(list).is_some_and(|first| {
                        let last = dom.child_handles(list).last().unwrap_or(first);
                        node_edges(dom, first).is_some_and(|(_, first_end)| {
                            boundary_order(dom, start, first_end).is_some_and(|order| order.is_lt())
                        }) && node_edges(dom, last).is_some_and(|(last_start, _)| {
                            boundary_order(dom, last_start, end).is_some_and(|order| order.is_lt())
                        })
                    })
            })
            .collect::<Vec<_>>();
        for &list in &lists {
            self.replace(list, self.kind.tag_name(), self.before(list)?)?;
        }
        Some(!lists.is_empty())
    }

    fn unlist_items(&mut self, list: DomHandle, items: &[DomHandle]) -> Option<()> {
        let parent = self.dom().parent_node(list)?;
        if self.dom().is_html_element_named(parent, "li")
            && let Some(outer) = self.dom().parent_node(parent)
            && EditingListKind::at(self.dom(), outer).is_some()
            && self.editable(outer)
        {
            // Outdent into the surrounding list. Trailing nested items stay
            // under the last promoted item and keep their original order.
            let first = *items.first()?;
            let last = *items.last()?;
            let trailing = self.following_siblings(last);
            if !trailing.is_empty() {
                let continuation = self.copy_element(list, self.kind.tag_name(), true)?;
                self.insert(
                    continuation,
                    Position {
                        parent: last,
                        before: None,
                    },
                )?;
                self.move_nodes(
                    trailing,
                    Position {
                        parent: continuation,
                        before: None,
                    },
                )?;
            }
            let leading_items = self.dom().node(first)?.prev_sibling().is_some();
            let position = if leading_items {
                self.split_after(parent, list)?
            } else {
                self.split_around(parent, &[list])?
            };
            self.move_nodes(items.iter().copied(), position)?;
            self.remove_empty_container(list, first, last)?;
            return self.remove_empty_container(parent, first, last);
        }
        if let [item] = items
            && self.unwrap_single_cell_item(parent, list, *item)?
        {
            return Some(());
        }
        let position = self.split_around(list, items)?;
        if EditingListKind::at(self.dom(), position.parent).is_some() {
            let remove_list = self.dom().child_handles(list).count() == items.len();
            self.move_children_preserving_ranges(list, items, position, remove_list)?;
            return self.remove_empty_container(list, *items.first()?, *items.last()?);
        }

        let paragraph = self
            .dom()
            .node(self.document)?
            .as_document()?
            .paragraph_separator()
            .tag_name();
        let mut first = None;
        let mut last = None;
        for &item in items {
            let [from, to] = if self.dom().is_html_element_named(item, "li") {
                self.unlist_item(item, paragraph, position)?
            } else {
                self.move_children_preserving_ranges(list, &[item], position, false)?;
                [item, item]
            };
            first.get_or_insert(from);
            last = Some(to);
        }
        self.remove_empty_container(list, first?, last?)
    }

    fn unwrap_single_cell_item(
        &mut self,
        cell: DomHandle,
        list: DomHandle,
        item: DomHandle,
    ) -> Option<bool> {
        let dom = self.dom();
        if !dom.is_html_element_named(cell, "td") && !dom.is_html_element_named(cell, "th") {
            return Some(false);
        }
        if dom.first_child(cell) != Some(list)
            || dom.next_sibling(list).is_some()
            || dom.first_child(list) != Some(item)
            || dom.next_sibling(item).is_some()
            || self.has_attributes(list)
            || self.has_attributes(item)
        {
            return Some(false);
        }
        let children = dom.child_nodes(item)?;
        let (Some(&first), Some(&last)) = (children.first(), children.last()) else {
            return Some(false);
        };
        // A cell supplies the block boundary when its only item becomes
        // ordinary content again.
        self.move_nodes(children, self.before(list)?)?;
        self.remove_empty_container(item, first, last)?;
        self.remove_empty_container(list, first, last)?;
        Some(true)
    }

    fn unlist_item(
        &mut self,
        item: DomHandle,
        paragraph: &str,
        position: Position,
    ) -> Option<[DomHandle; 2]> {
        let children = self.dom().child_nodes(item)?;
        let contains_block = children.iter().any(|&child| {
            self.dom().node(child).is_some_and(Node::is_element) && !self.inline(child)
        });
        if !contains_block || self.has_attributes(item) {
            let tag = if contains_block { "div" } else { paragraph };
            let block = self.replace(item, tag, position)?;
            if children.is_empty() {
                self.create_at(
                    "br",
                    Position {
                        parent: block,
                        before: None,
                    },
                )?;
            }
            return Some([block, block]);
        }

        let mut first = None;
        let mut last = None;
        let mut inline_block = None;
        for child in children {
            let output = if self.dom().node(child)?.is_element() && !self.inline(child) {
                self.move_nodes([child], position)?;
                inline_block = None;
                child
            } else {
                let block = if let Some(block) = inline_block {
                    block
                } else {
                    let block = self.create_at(paragraph, position)?;
                    inline_block = Some(block);
                    block
                };
                self.move_nodes(
                    [child],
                    Position {
                        parent: block,
                        before: None,
                    },
                )?;
                block
            };
            first.get_or_insert(output);
            last = Some(output);
        }
        let output = [first?, last?];
        self.remove_empty_container(item, output[0], output[1])?;
        Some(output)
    }

    fn place_new_list(&mut self, list: DomHandle) -> Option<()> {
        while let Some(parent) = self
            .dom()
            .parent_node(list)
            .filter(|&parent| parent != self.host)
        {
            let node = self.dom().node(parent)?;
            let prohibited = requires_phrasing_content(node)
                || (node.namespace() == Some(XHTML_NS)
                    && matches!(
                        node.local_name(),
                        Some(
                            "colgroup"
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
                    ));
            if !prohibited {
                break;
            }
            let position = self.split_around(parent, &[list])?;
            self.move_nodes([list], position)?;
            self.remove_empty_container(parent, list, list)?;
        }
        nest_indented_list(
            self.scope,
            self.runtime_ptr,
            self.document,
            self.host,
            self.is_editable,
            self.bookmarks,
            list,
        )
    }

    // Make a sibling insertion position for a contiguous run of children.
    // The original wrapper stays with the leading or trailing unedited run.
    fn split_around(&mut self, container: DomHandle, nodes: &[DomHandle]) -> Option<Position> {
        let first = *nodes.first()?;
        if self.dom().node(first)?.prev_sibling().is_none() {
            return self.before(container);
        }
        self.split_after(container, *nodes.last()?)
    }

    fn split_after(&mut self, container: DomHandle, child: DomHandle) -> Option<Position> {
        let position = self.after(container)?;
        let following = self.following_siblings(child);
        if following.is_empty() {
            return Some(position);
        }
        let tag = self.dom().node(container)?.local_name()?.to_owned();
        let continuation = self.copy_element(container, &tag, true)?;
        self.insert(continuation, position)?;
        self.move_children_preserving_ranges(
            container,
            &following,
            Position {
                parent: continuation,
                before: None,
            },
            false,
        )?;
        self.before(continuation)
    }

    fn merge_neighbors(&mut self, list: DomHandle) -> Option<bool> {
        // An existing list can receive items without losing its attributes.
        // Only discard a list element if it carries no attributes of its own.
        if self.has_attributes(list) || !self.is_mergeable_list(list) {
            return Some(false);
        }
        let next = self.adjacent_list(list, false);
        let kept = if let Some((previous, gap)) = self.adjacent_list(list, true) {
            self.merge_into(previous, list, false, &gap)?;
            if let Some((next, gap)) = next
                && !self.has_attributes(next)
                && !self.has_attributes(previous)
            {
                self.merge_into(previous, next, false, &gap)?;
            }
            previous
        } else if let Some((next, gap)) = next {
            self.merge_into(next, list, true, &gap)?;
            next
        } else {
            return Some(false);
        };
        // After the two lines become one list, a plain div around the
        // whole block no longer separates it from any other content.
        while let Some(wrapper) = self.dom().parent_node(kept)
            && wrapper != self.host
            && self.dom().child_handles(wrapper).eq([kept])
            && let Some(parent) = self.dom().parent_node(wrapper)
            && is_only_plain_div_line(self.dom(), parent, wrapper)
            && self.editable(parent)
        {
            self.move_children_preserving_ranges(wrapper, &[kept], self.before(wrapper)?, true)?;
            self.remove_empty_container(wrapper, kept, kept)?;
        }
        Some(true)
    }

    fn adjacent_list(
        &self,
        anchor: DomHandle,
        previous: bool,
    ) -> Option<(DomHandle, Vec<DomHandle>)> {
        let dom = self.dom();
        let parent = dom.parent_node(anchor)?;
        let sibling = |node| {
            if previous {
                dom.previous_sibling(node)
            } else {
                dom.next_sibling(node)
            }
        };
        let mut candidate = sibling(anchor)?;
        let mut gap = Vec::new();
        while is_collapsed_whitespace(self.runtime(), parent, dom.node(candidate)?) {
            if !self.editable(candidate) {
                return None;
            }
            gap.push(candidate);
            candidate = sibling(candidate)?;
        }
        if !self.is_mergeable_list(candidate)
            || !gap.is_empty() && (self.inline(anchor) || self.inline(candidate))
        {
            return None;
        }
        if previous {
            gap.reverse();
        }
        Some((candidate, gap))
    }

    fn is_mergeable_list(&self, node: DomHandle) -> bool {
        EditingListKind::at(self.dom(), node) == Some(self.kind)
            && self.editable(node)
            && self
                .dom()
                .node(node)
                .is_some_and(|data| visible_content(self.runtime(), node, data))
    }

    fn has_attributes(&self, node: DomHandle) -> bool {
        self.dom()
            .node(node)
            .and_then(Node::as_element)
            .is_some_and(|element| !element.attributes().is_empty())
    }

    fn merge_into(
        &mut self,
        kept: DomHandle,
        removed: DomHandle,
        prepend: bool,
        gap: &[DomHandle],
    ) -> Option<()> {
        // Keep collapsed text and its live ranges between the two runs of
        // items. Moving it first also gives the incoming items the right offset.
        if !gap.is_empty() {
            let before = if prepend {
                self.dom().first_child(kept)
            } else {
                None
            };
            self.move_children_preserving_ranges(
                self.dom().parent_node(kept)?,
                gap,
                Position {
                    parent: kept,
                    before,
                },
                false,
            )?;
        }
        let children = self.dom().child_nodes(removed)?;
        let count = children.len() as u32;
        let before = if prepend {
            self.dom().first_child(kept)
        } else {
            None
        };
        let offset = if prepend {
            0
        } else {
            self.dom().child_handles(kept).count() as u32
        };
        self.move_children_preserving_ranges(
            removed,
            &children,
            Position {
                parent: kept,
                before,
            },
            true,
        )?;
        self.remove(removed)?;
        self.follow_removed(
            removed,
            Boundary {
                container: kept,
                offset,
            },
            count,
        );
        Some(())
    }

    fn replace(&mut self, old: DomHandle, tag: &str, position: Position) -> Option<DomHandle> {
        let replacement = self.copy_element(old, tag, false)?;
        self.replace_with(old, replacement, position)?;
        Some(replacement)
    }

    fn replace_with(
        &mut self,
        old: DomHandle,
        replacement: DomHandle,
        position: Position,
    ) -> Option<()> {
        let children = self.dom().child_nodes(old)?;
        self.insert(replacement, position)?;
        self.move_children_preserving_ranges(
            old,
            &children,
            Position {
                parent: replacement,
                before: None,
            },
            true,
        )?;
        self.remove(old)?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_replaced_node(old, replacement);
        }
        Some(())
    }

    fn copy_element(&self, source: DomHandle, tag: &str, drop_id: bool) -> Option<DomHandle> {
        copy_editing_element(
            unsafe { &mut *self.runtime_ptr },
            self.document,
            source,
            tag,
            drop_id,
        )
    }

    fn create_at(&mut self, tag: &str, position: Position) -> Option<DomHandle> {
        let node = self.new_element(tag);
        self.insert(node, position)?;
        Some(node)
    }

    fn new_element(&self, tag: &str) -> DomHandle {
        create_editing_element(unsafe { &mut *self.runtime_ptr }, self.document, tag)
    }

    fn insert(&mut self, child: DomHandle, position: Position) -> Option<()> {
        self.editable(position.parent).then_some(())?;
        unsafe { &mut *self.runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                position.parent,
                child,
                position.before,
            )
            .then_some(())
    }

    fn move_nodes(
        &mut self,
        nodes: impl IntoIterator<Item = DomHandle>,
        position: Position,
    ) -> Option<()> {
        move_editing_nodes(
            self.scope,
            self.runtime_ptr,
            nodes,
            position.parent,
            position.before,
        )
    }

    fn move_children_preserving_ranges(
        &mut self,
        source: DomHandle,
        children: &[DomHandle],
        position: Position,
        move_outer_edges: bool,
    ) -> Option<()> {
        super::super::bookmarks::move_children_preserving_ranges(
            self.scope,
            self.runtime_ptr,
            source,
            (position.parent, position.before),
            children,
            move_outer_edges,
        )
    }

    fn remove_empty_container(
        &mut self,
        old: DomHandle,
        first: DomHandle,
        last: DomHandle,
    ) -> Option<()> {
        if self.dom().first_child(old).is_none() {
            self.remove(old)?;
            let (before, _) = node_edges(self.dom(), first)?;
            let (_, after) = node_edges(self.dom(), last)?;
            self.follow_removed(old, before, after.offset.checked_sub(before.offset)?);
        }
        Some(())
    }

    fn remove_break(&mut self, node: DomHandle) -> Option<()> {
        let (before, _) = node_edges(self.dom(), node)?;
        self.remove(node)?;
        self.follow_removed(node, before, 0);
        Some(())
    }

    fn follow_removed(&mut self, removed: DomHandle, destination: Boundary, count: u32) {
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, after) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(dom, removed, destination, count, after);
        }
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

    fn before(&self, node: DomHandle) -> Option<Position> {
        Some(Position {
            parent: self.dom().parent_node(node)?,
            before: Some(node),
        })
    }

    fn after(&self, node: DomHandle) -> Option<Position> {
        Some(Position {
            parent: self.dom().parent_node(node)?,
            before: self.dom().next_sibling(node),
        })
    }

    fn following_siblings(&self, node: DomHandle) -> Vec<DomHandle> {
        std::iter::successors(self.dom().next_sibling(node), |&node| {
            self.dom().next_sibling(node)
        })
        .collect()
    }

    fn inline(&self, node: DomHandle) -> bool {
        is_inline_node(self.runtime(), node)
    }

    fn editable(&self, node: DomHandle) -> bool {
        (self.is_editable)(self.runtime(), node)
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }
}
