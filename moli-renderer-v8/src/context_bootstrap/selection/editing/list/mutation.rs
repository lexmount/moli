use std::collections::{HashSet, VecDeque};

use super::super::bookmarks::SelectionBookmark;
use super::super::horizontal_rule::requires_phrasing_content;
use super::super::{boundary_order, fragment_insertion_point, move_editing_nodes};
use super::EditingListKind;
use super::selection::{is_inline_node, list_item_for_content, node_edges};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};

#[derive(Clone, Copy)]
struct Position {
    parent: DomHandle,
    before: Option<DomHandle>,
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
        nodes: Vec<DomHandle>,
        selection: [Boundary; 2],
        disable: bool,
    ) -> Option<bool> {
        let mut changed = !disable && self.convert_selected_sublists(&nodes, selection)?;
        let (item_contents, blocks): (Vec<_>, Vec<_>) = nodes.into_iter().partition(|&node| {
            self.editable(node) && list_item_for_content(self.dom(), self.host, node).is_some()
        });
        changed |= self.apply_blocks(blocks, disable)?;

        // A range crossing a nested list can include only part of its
        // enclosing item. Descendant edits may split that item, so resolve
        // the owners of the selected text after moving the sublists.
        let mut seen = HashSet::new();
        let items = item_contents
            .into_iter()
            .filter_map(|node| list_item_for_content(self.dom(), self.host, node))
            .filter(|&item| seen.insert(item))
            .collect();
        changed |= self.apply_blocks(items, disable)?;
        Some(changed)
    }

    fn apply_blocks(&mut self, nodes: Vec<DomHandle>, disable: bool) -> Option<bool> {
        let mut changed = false;
        let mut pending = VecDeque::from(nodes);
        let mut lists_to_merge = Vec::new();
        while let Some(node) = pending.pop_front() {
            let Some(parent) = self.dom().parent_node(node) else {
                continue;
            };
            let editable = self.editable(node);
            if editable && let Some(kind) = EditingListKind::at(self.dom(), node) {
                let children = self.dom().child_nodes(node)?;
                if disable || children.iter().any(|&child| !self.editable(child)) {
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
                continue;
            }
            if editable
                && self.dom().is_html_element_named(node, "li")
                && let Some(parent_kind) = EditingListKind::at(self.dom(), parent)
            {
                let mut items = vec![node];
                while let Some(&next) = pending.front() {
                    if self.dom().next_sibling(*items.last()?) != Some(next)
                        || !self.dom().is_html_element_named(next, "li")
                        || !self.editable(next)
                    {
                        break;
                    }
                    pending.pop_front();
                    items.push(next);
                }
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
            } else if !disable && self.editable(parent) {
                let mut line = vec![node];
                while let Some(&next) = pending.front() {
                    let last = *line.last()?;
                    if self.dom().next_sibling(last) != Some(next)
                        || self.dom().is_html_element_named(last, "br")
                        || !self.inline(last)
                        || !self.inline(next)
                    {
                        break;
                    }
                    pending.pop_front();
                    line.push(next);
                }
                if line.iter().any(|&node| self.editable(node)) {
                    lists_to_merge.push(self.wrap_line(&line)?);
                    changed = true;
                }
            }
        }
        for list in lists_to_merge {
            if self.dom().parent_node(list).is_some() {
                changed |= self.merge_neighbors(list)?;
            }
        }
        Some(changed)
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
        self.lift_list(list)?;
        self.merge_neighbors(list)?;
        Some(item)
    }

    fn wrap_line(&mut self, nodes: &[DomHandle]) -> Option<DomHandle> {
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
        let list = self.create_at(self.kind.tag_name(), self.before(first)?)?;
        let item_position = Position {
            parent: list,
            before: None,
        };
        if nodes.len() == 1
            && self.dom().node(first).is_some_and(|node| {
                node.namespace() == Some(XHTML_NS) && matches!(node.local_name(), Some("p" | "div"))
            })
        {
            let item = self.replace(first, "li", item_position)?;
            if self.dom().first_child(item).is_none() {
                self.create_at(
                    "br",
                    Position {
                        parent: item,
                        before: None,
                    },
                )?;
            }
        } else {
            let item = self.create_at("li", item_position)?;
            self.move_nodes(
                nodes.iter().copied(),
                Position {
                    parent: item,
                    before: None,
                },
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
        self.lift_list(list)?;
        Some(list)
    }

    fn convert_items(&mut self, original: DomHandle, items: &[DomHandle]) -> Option<DomHandle> {
        let position = self.split_around(original, items)?;
        let list = self.create_at(self.kind.tag_name(), position)?;
        self.move_nodes(
            items.iter().copied(),
            Position {
                parent: list,
                before: None,
            },
        )?;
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
            self.move_nodes(items.iter().copied(), position)?;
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
            let [from, to] = self.unlist_item(item, paragraph, position)?;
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

    fn lift_list(&mut self, list: DomHandle) -> Option<()> {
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
        Some(())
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
        self.move_nodes(
            following,
            Position {
                parent: continuation,
                before: None,
            },
        )?;
        self.before(continuation)
    }

    fn merge_neighbors(&mut self, list: DomHandle) -> Option<bool> {
        let next = self
            .dom()
            .next_sibling(list)
            .filter(|&other| self.can_merge(list, other));
        if let Some(previous) = self
            .dom()
            .node(list)?
            .prev_sibling()
            .filter(|&other| self.can_merge(list, other))
        {
            self.merge_into(previous, list, false)?;
            if let Some(next) = next {
                self.merge_into(previous, next, false)?;
            }
        } else if let Some(next) = next {
            self.merge_into(next, list, true)?;
        } else {
            return Some(false);
        }
        Some(true)
    }

    fn can_merge(&self, list: DomHandle, candidate: DomHandle) -> bool {
        let dom = self.dom();
        [list, candidate].into_iter().all(|node| {
            self.editable(node)
                && EditingListKind::at(dom, node) == Some(self.kind)
                && !self.has_attributes(node)
        })
    }

    fn has_attributes(&self, node: DomHandle) -> bool {
        self.dom()
            .node(node)
            .and_then(Node::as_element)
            .is_some_and(|element| !element.attributes().is_empty())
    }

    fn merge_into(&mut self, kept: DomHandle, removed: DomHandle, prepend: bool) -> Option<()> {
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
        self.move_nodes(
            children,
            Position {
                parent: kept,
                before,
            },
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
        let children = self.dom().child_nodes(old)?;
        self.insert(replacement, position)?;
        self.move_nodes(
            children,
            Position {
                parent: replacement,
                before: None,
            },
        )?;
        self.remove(old)?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_replaced_node(old, replacement);
        }
        Some(replacement)
    }

    fn copy_element(&self, source: DomHandle, tag: &str, drop_id: bool) -> Option<DomHandle> {
        let element = self.dom().node(source)?.as_element()?;
        let attributes = element
            .attributes()
            .iter()
            .filter(|attr| !drop_id || attr.local_name() != "id" || !attr.namespace().is_empty())
            .map(|attr| {
                (
                    attr.clone(),
                    element.attribute_value_utf16_units(attr).map(<[_]>::to_vec),
                )
            })
            .collect::<Vec<_>>();
        let node = self.new_element(tag);
        let dom = unsafe { &mut *self.runtime_ptr }.dom_host_mut();
        for (attr, units) in attributes {
            if let Some(units) = units {
                dom.set_attribute_ns_utf16_units_mutation_outcome(
                    node,
                    Some(attr.namespace()),
                    attr.prefix(),
                    attr.local_name(),
                    attr.value(),
                    units,
                );
            } else {
                dom.set_attribute_ns(
                    node,
                    Some(attr.namespace()),
                    attr.prefix(),
                    attr.local_name(),
                    attr.value(),
                );
            }
        }
        Some(node)
    }

    fn create_at(&mut self, tag: &str, position: Position) -> Option<DomHandle> {
        let node = self.new_element(tag);
        self.insert(node, position)?;
        Some(node)
    }

    fn new_element(&self, tag: &str) -> DomHandle {
        unsafe { &mut *self.runtime_ptr }
            .dom_host_mut()
            .create_element_without_attributes_for_document(
                self.document,
                tag.to_owned(),
                XHTML_NS.to_owned(),
                None,
            )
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
