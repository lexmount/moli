use super::block_selection::{
    block_bounds_including_table_groups, is_inline_node, node_edges, ordered_selection,
    selection_overlap, visible_content,
};
use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::horizontal_rule::requires_phrasing_content;
use super::line_break::collapsed_prefix;
use super::{copy_editing_element, create_editing_element, move_editing_nodes};
use crate::context_bootstrap::selection::selection_range;
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Node, NodeType};
use crate::native_bridge::document::DeletionSource;
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};
use moli_css_parse::{CssDeclarationBlock, parse_declaration_block};

mod lists;
use lists::list_tag;

pub(crate) fn indent_editable_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    outdent: bool,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    edit_indentation(
        scope,
        runtime_ptr,
        document,
        host,
        &is_editable,
        |edit, points| edit.apply(points, outdent),
    )
    .map(|_| ())
}

pub(super) fn is_indentation_element(node: &Node) -> bool {
    indentation_kind(node).is_some()
}

pub(super) fn normalize_selected_sublists(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    bookmarks: &mut [SelectionBookmark; 2],
    points: [Boundary; 2],
) -> Option<bool> {
    let mut edit = IndentationEdit::new(scope, runtime_ptr, document, host, is_editable, bookmarks);
    edit.normalize_list_ancestors(points)?;
    Some(edit.changed)
}

// A list created at the start of an indentation can continue the preceding
// list one level deeper. Keep any unselected tail in its original wrapper.
pub(super) fn nest_indented_list(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    bookmarks: &mut [SelectionBookmark; 2],
    list: DomHandle,
) -> Option<()> {
    let mut edit = IndentationEdit::new(scope, runtime_ptr, document, host, is_editable, bookmarks);
    let wrapper = edit.dom().parent_node(list)?;
    let tag = list_tag(edit.dom(), list)?;
    let Some(outer) = edit
        .previous(wrapper)
        .filter(|&node| edit.can_join(node, Some(tag)))
    else {
        return Some(());
    };
    if edit.previous(list).is_some()
        || !edit.can_join(wrapper, None)
        || edit
            .dom()
            .next_sibling(list)
            .is_some_and(|node| edit.can_join(node, Some(tag)))
    {
        return Some(());
    }

    if let Some(last) = edit.dom().last_child(outer) {
        edit.normalize_sublists(last)?;
    }
    let existing = edit
        .dom()
        .last_child(outer)
        .filter(|&node| edit.can_join(node, Some(tag)));
    if let Some(existing) = existing {
        edit.move_contents_and_remove(list, existing, None)?;
        if edit.dom().first_child(wrapper).is_none() {
            edit.remove_at_boundary(wrapper)?;
        }
    } else if edit.dom().next_sibling(list).is_none() {
        edit.move_contents_and_remove(wrapper, outer, None)?;
    } else {
        edit.move_children_preserving_ranges(wrapper, &[list], outer, None, false)?;
    }
    Some(())
}

pub(super) enum BackspaceEdit {
    Outdent,
    LiftFirstItem(DomHandle),
    MergeItems([DomHandle; 2]),
    UnwrapAnchor(DomHandle),
}

pub(super) fn backspace_at_block_start(
    runtime: &PageScriptHost,
    host: DomHandle,
    block: DomHandle,
    source: DeletionSource,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<BackspaceEdit> {
    let dom = runtime.dom_host();
    if block != host
        && let Some(parent) = dom.parent_node(block)
        && parent != host
        && allows_list_item(dom, parent, block)
        && is_editable(runtime, parent)
        && std::iter::successors(dom.previous_sibling(block), |&node| {
            dom.previous_sibling(node)
        })
        .all(|node| ignorable_list_spacing(runtime, parent, node))
    {
        return Some(BackspaceEdit::LiftFirstItem(block));
    }
    // Only the legacy delete command outdents at a paragraph boundary.
    // Backspace looks for a preceding line, even inside a blockquote.
    if source == DeletionSource::Keyboard {
        return None;
    }
    std::iter::successors(Some(block), |&node| dom.parent_node(node))
        .take_while(|&node| {
            node != host
                && !dom.is_html_element_named(node, "td")
                && !dom.is_html_element_named(node, "th")
                && is_editable(runtime, node)
        })
        .any(|node| dom.node(node).is_some_and(is_indentation_element))
        .then_some(BackspaceEdit::Outdent)
}

pub(super) fn allows_list_item(dom: &DomHost, parent: DomHandle, item: DomHandle) -> bool {
    (list_tag(dom, parent).is_some() && dom.is_html_element_named(item, "li"))
        || (dom.is_html_element_named(parent, "dl") && is_description_item(dom, item))
}

fn is_description_item(dom: &DomHost, node: DomHandle) -> bool {
    dom.is_html_element_named(node, "dt") || dom.is_html_element_named(node, "dd")
}

pub(super) fn ignorable_list_spacing(
    runtime: &PageScriptHost,
    list: DomHandle,
    node: DomHandle,
) -> bool {
    runtime.dom_host().node(node).is_some_and(|node| {
        node.node_type() == NodeType::Comment
            || node
                .character_data_value()
                .filter(|_| is_space_text(node))
                .is_some_and(|text| {
                    let units = text.utf16_units();
                    collapsed_prefix(runtime, list, &units) == units.len()
                })
    })
}

pub(super) fn apply_backspace_edit(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    action: BackspaceEdit,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    edit_indentation(
        scope,
        runtime_ptr,
        document,
        host,
        is_editable,
        |edit, points| match action {
            BackspaceEdit::Outdent => edit.apply(points, true),
            BackspaceEdit::LiftFirstItem(item) => {
                edit.normalize_list_ancestors(points)?;
                edit.lift_first_item(item)
            }
            BackspaceEdit::MergeItems(items) => edit.merge_list_items(items),
            BackspaceEdit::UnwrapAnchor(anchor) => edit.unwrap(anchor),
        },
    )
}

fn edit_indentation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    apply: impl FnOnce(&mut IndentationEdit<'_, '_, '_>, [Boundary; 2]) -> Option<()>,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let [start, end] = ordered_selection(runtime, document)?;
    let dom = runtime.dom_host();
    let backward = runtime.document_selection_is_backward(document);
    let first = SelectionBookmark::new(dom, start, false);
    let mut bookmarks = [
        first,
        if start == end {
            first
        } else {
            SelectionBookmark::new(dom, end, true)
        },
    ];
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut edit = IndentationEdit::new(
            scope,
            runtime_ptr,
            document,
            host,
            is_editable,
            &mut bookmarks,
        );
        apply(&mut edit, [start, end])?;
        let changed = edit.changed;
        if changed {
            let dom = unsafe { &*runtime_ptr }.dom_host();
            restore_editing_selection(scope, dom, selection, range, &bookmarks, backward)?;
        }
        Some(changed)
    })
}

struct IndentationEdit<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: &'a dyn Fn(&PageScriptHost, DomHandle) -> bool,
    bookmarks: &'a mut [SelectionBookmark; 2],
    changed: bool,
}

impl<'a, 's, 'p> IndentationEdit<'a, 's, 'p> {
    fn new(
        scope: &'a mut v8::PinScope<'s, 'p>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        is_editable: &'a dyn Fn(&PageScriptHost, DomHandle) -> bool,
        bookmarks: &'a mut [SelectionBookmark; 2],
    ) -> Self {
        Self {
            scope,
            runtime_ptr,
            document,
            host,
            is_editable,
            bookmarks,
            changed: false,
        }
    }

    fn apply(&mut self, points: [Boundary; 2], outdent: bool) -> Option<()> {
        if !outdent && points[0] == points[1] {
            let Boundary { container, offset } = points[0];
            // A single trailing break after text in a block does not open
            // another line. Treat a caret after it as part of that block.
            if self.editable(container)
                && !self.inline(container)
                && offset as usize == self.dom().child_handles(container).count()
                && self.dom().parent_node(container).is_some_and(|parent| {
                    self.can_insert_block(parent) || list_tag(self.dom(), parent).is_some()
                })
                && let Some(br) = self.trailing_break(container)
            {
                self.remove_at_boundary(br)?;
            }
        }
        let targets = self.indentation_targets(outdent)?;
        if !outdent
            && let Some(first) = targets.iter().copied().find(|&node| self.visible(node))
            && self.dom().is_html_element_named(first, "li")
            && let Some(previous) = self.previous_visible_sibling(first)
        {
            self.normalize_sublists(previous)?;
        }

        let mut targets = targets.into_iter().peekable();
        while let Some(node) = targets.next() {
            let Some(parent) = self.dom().parent_node(node) else {
                continue;
            };
            if outdent
                && (list_tag(self.dom(), node).is_some() || list_tag(self.dom(), parent).is_none())
            {
                self.outdent_node(node)?;
                continue;
            }
            let mut siblings = vec![node];
            let mut last = node;
            while let Some(next) = targets.next_if(|&next| {
                self.dom().next_sibling(last) == Some(next)
                    && (!outdent || list_tag(self.dom(), next).is_none())
            }) {
                siblings.push(next);
                last = next;
            }
            if outdent {
                self.outdent_list_items(parent, &siblings)?;
            } else {
                self.indent_siblings(siblings, self.css_styling_enabled())?;
            }
        }
        Some(())
    }

    fn indentation_targets(&mut self, outdent: bool) -> Option<Vec<DomHandle>> {
        let points = [
            self.bookmarks[0].resolve(self.dom())?,
            self.bookmarks[1].resolve(self.dom())?,
        ];
        if !outdent && let Some(item) = self.list_item_with_selected_tail(points) {
            return Some(vec![item]);
        }

        self.normalize_list_ancestors(points)?;
        let points = [
            self.bookmarks[0].resolve(self.dom())?,
            self.bookmarks[1].resolve(self.dom())?,
        ];
        let bounds = block_bounds_including_table_groups(self.runtime(), self.host, points)?;
        self.targets(bounds, outdent)
    }

    fn normalize_list_ancestors(&mut self, points: [Boundary; 2]) -> Option<()> {
        let mut list_items = Vec::new();
        for point in points {
            let ancestors =
                std::iter::successors(Some(point.container), |&node| self.dom().parent_node(node))
                    .take_while(|&node| self.editable(node))
                    .filter(|&node| self.dom().is_html_element_named(node, "li"))
                    .collect::<Vec<_>>();
            for item in ancestors.into_iter().rev() {
                if !list_items.contains(&item) {
                    list_items.push(item);
                }
            }
        }
        for item in list_items {
            self.normalize_sublists(item)?;
        }
        Some(())
    }

    fn targets(&self, bounds: [Boundary; 2], outdent: bool) -> Option<Vec<DomHandle>> {
        let mut targets = Vec::new();
        let dom = self.dom();
        let mut pending = dom.child_handles_reversed(self.host).collect::<Vec<_>>();
        while let Some(node) = pending.pop() {
            let Some(cuts) = selection_overlap(dom, node, bounds)? else {
                continue;
            };
            let data = dom.node(node)?;
            let editable = self.editable(node);
            let inside_list = dom
                .parent_node(node)
                .is_some_and(|p| list_tag(dom, p).is_some());
            let eligible = if !outdent {
                can_indent(data)
            } else if list_tag(dom, node).is_some() {
                dom.child_handles(node).all(|child| self.editable(child))
            } else {
                inside_list && data.is_html_element_named("li")
                    || dom.child_handles(node).all(|child| !self.editable(child))
            };
            // A selected non-editable inline element can move as a unit
            // with its surrounding editable text.
            let atomic_inline = !outdent
                && !editable
                && data.as_element().is_some_and(|element| {
                    element.content_editable_state() == ContentEditableState::False
                })
                && dom
                    .parent_node(node)
                    .is_some_and(|p| p == self.host || self.editable(p))
                && is_inline_node(self.runtime(), node);
            if cuts.iter().all(Option::is_none) && eligible && (editable || atomic_inline) {
                targets.push(node);
            } else if editable {
                pending.extend(dom.child_handles_reversed(node));
            }
        }
        Some(targets)
    }

    fn indent_siblings(&mut self, mut nodes: Vec<DomHandle>, css: bool) -> Option<()> {
        let Some(&first) = nodes.first() else {
            return Some(());
        };
        if !nodes.iter().any(|&node| self.visible(node)) {
            return Some(());
        }
        let parent = self.dom().parent_node(first)?;
        let list = list_tag(self.dom(), parent);
        if list.is_none() && !self.can_insert_block(parent) {
            return Some(());
        }

        let last = *nodes.last()?;
        if self.inline(last)
            && !self.is_break(last)
            && let Some(next) = self.dom().next_sibling(last)
            && self.is_break(next)
            && self.editable(next)
        {
            nodes.push(next);
        }
        let leading = std::iter::successors(self.previous(first), |&node| self.previous(node))
            .take_while(|&node| self.editable(node) && !self.visible(node))
            .collect::<Vec<_>>();
        nodes.splice(..0, leading.into_iter().rev());
        while let Some(next) = self
            .dom()
            .next_sibling(*nodes.last()?)
            .filter(|&node| self.editable(node) && !self.visible(node))
        {
            nodes.push(next);
        }
        let first = *nodes.first()?;
        let last = *nodes.last()?;
        let previous = self
            .previous(first)
            .filter(|&node| self.can_join(node, list));
        let next = self
            .dom()
            .next_sibling(last)
            .filter(|&node| self.can_join(node, list));
        let wrapper = if let Some(previous) = previous {
            self.separate_inline_content(
                previous,
                self.last_visible_child(previous),
                Some(first),
                None,
            )?;
            self.move_nodes(nodes, previous, None)?;
            if let Some(next) = next {
                self.separate_inline_content(
                    previous,
                    self.last_visible_child(previous),
                    self.first_visible_child(next),
                    None,
                )?;
                self.move_contents_and_remove(next, previous, None)?;
            }
            previous
        } else if let Some(next) = next {
            let reference = self.dom().first_child(next);
            let separator = self.separate_inline_content(
                next,
                Some(last),
                self.first_visible_child(next),
                reference,
            )?;
            self.move_nodes(nodes, next, separator.or(reference))?;
            next
        } else {
            let wrapper = self.create(list.unwrap_or("blockquote"));
            if list.is_none() && css {
                self.set_attribute(
                    wrapper,
                    "style",
                    "margin: 0 0 0 40px; border: none; padding: 0px;",
                )?;
            }
            self.insert(wrapper, parent, Some(first))?;
            self.move_nodes(nodes, wrapper, None)?;
            wrapper
        };
        if list.is_none() {
            if let Some(br) = self.trailing_break(wrapper) {
                self.remove_at_boundary(br)?;
            }
            if let Some(previous) = self.previous_visible_sibling(wrapper)
                && self.inline(previous)
                && let Some(br) = std::iter::successors(Some(previous), |&node| {
                    self.last_visible_child(node)
                        .filter(|&child| self.inline(child))
                })
                .last()
                .filter(|&node| self.is_redundant_break(node))
            {
                self.remove_at_boundary(br)?;
            }
            while let Some(parent) = self.dom().parent_node(wrapper)
                && !allows_block(self.dom().node(parent)?)
            {
                self.lift_siblings(&[wrapper])?;
            }
        }
        Some(())
    }

    fn outdent_node(&mut self, node: DomHandle) -> Option<()> {
        if !self.editable(node) {
            return Some(());
        }
        if indentation_kind(self.dom().node(node)?).is_some() {
            return self.remove_indentation(node);
        }
        let mut chain = std::iter::successors(self.dom().parent_node(node), |&parent| {
            self.dom().parent_node(parent)
        })
        .take_while(|&parent| self.editable(parent) && list_tag(self.dom(), parent).is_none())
        .collect::<Vec<_>>();
        let mut candidates = chain
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(index, parent)| {
                indentation_kind(self.dom().node(parent)?).map(|kind| (index, kind))
            });
        let first = candidates.next();
        let chosen = match first {
            Some((_, IndentationKind::Simple)) => first,
            _ => candidates
                .find(|(_, kind)| *kind == IndentationKind::Simple)
                .or(first),
        };
        let Some((index, _)) = chosen else {
            if list_tag(self.dom(), node).is_some() {
                self.remove_list(node)?;
            }
            return Some(());
        };
        chain.truncate(index + 1);
        let quote = *chain.last()?;
        let mut branches = chain.iter().copied().skip(1).zip(chain.iter().copied());
        while let Some((parent, target)) = branches.next_back() {
            self.indent_other_children(parent, target)?;
        }
        self.indent_other_children(*chain.first()?, node)?;
        self.remove_indentation(quote)
    }

    fn indent_other_children(&mut self, parent: DomHandle, target: DomHandle) -> Option<()> {
        if self.inline(target)
            && !self.is_break(target)
            && let Some(next) = self.dom().next_sibling(target)
            && self.is_break(next)
            && self.editable(next)
        {
            self.remove_at_boundary(next)?;
        }
        let index = self.dom().child_index(parent, target)?;
        let children = self.dom().child_nodes(parent)?;
        for siblings in [&children[..index], &children[index + 1..]] {
            self.indent_siblings(siblings.to_vec(), false)?;
        }
        Some(())
    }

    fn remove_indentation(&mut self, node: DomHandle) -> Option<()> {
        if indentation_kind(self.dom().node(node)?)? == IndentationKind::Simple {
            return self.unwrap(node);
        }
        let element = self.dom().node(node)?.as_element()?;
        let mut declarations = inline_declarations(self.dom().node(node)?);
        let original_len = declarations.len();
        if element.attribute_ns("", "dir").is_some() {
            self.remove_attribute(node, "dir")?;
        }
        for index in (0..original_len).rev() {
            if let Some(name) = declarations.item(index)
                && indentation_property(&name)
            {
                declarations.remove_property(&name);
            }
        }
        if declarations.is_empty() && self.dom().has_attribute_ns(node, None, "style") {
            self.remove_attribute(node, "style")?;
        } else if declarations.len() != original_len {
            self.set_attribute(node, "style", &declarations.css_text())?;
        }
        if self.dom().is_html_element_named(node, "blockquote") {
            self.replace(node, "div")?;
        }
        Some(())
    }

    fn lift_siblings(&mut self, nodes: &[DomHandle]) -> Option<()> {
        let first = *nodes.first()?;
        let last = *nodes.last()?;
        let container = self.dom().parent_node(first)?;
        let parent = self.dom().parent_node(container)?;
        let has_leading = self.previous(first).is_some();
        let mut reference = Some(container);
        if has_leading {
            reference = self.dom().next_sibling(container);
            if let Some(next) = self.dom().next_sibling(last) {
                let tag = self.dom().node(container)?.local_name()?.to_owned();
                let continuation = copy_editing_element(
                    unsafe { &mut *self.runtime_ptr },
                    self.document,
                    container,
                    &tag,
                    true,
                )?;
                self.insert(continuation, parent, reference)?;
                let trailing =
                    std::iter::successors(Some(next), |&node| self.dom().next_sibling(node))
                        .collect::<Vec<_>>();
                self.move_nodes(trailing, continuation, None)?;
                reference = Some(continuation);
            }
        }
        if !has_leading && self.dom().next_sibling(last).is_none() {
            return self.unwrap(container);
        }
        self.move_nodes(nodes.iter().copied(), parent, reference)
    }

    fn unwrap(&mut self, node: DomHandle) -> Option<()> {
        let parent = self.dom().parent_node(node)?;
        let previous = self.previous_visible_sibling(node);
        let next = self.dom().next_sibling(node);
        if !self.inline(node) {
            self.separate_inline_content(
                parent,
                previous,
                self.first_visible_child(node),
                Some(node),
            )?;
            self.separate_inline_content(parent, self.last_visible_child(node), next, next)?;
        }
        self.move_contents_and_remove(node, parent, Some(node))
    }

    fn separate_inline_content(
        &mut self,
        parent: DomHandle,
        left: Option<DomHandle>,
        right: Option<DomHandle>,
        reference: Option<DomHandle>,
    ) -> Option<Option<DomHandle>> {
        if let Some(left) = left
            && let Some(right) = right
            && self.inline(left)
            && self.inline(right)
            && !self.is_break(left)
            && !self.is_break(right)
        {
            let br = self.create("br");
            self.insert(br, parent, reference)?;
            return Some(Some(br));
        }
        Some(None)
    }

    fn trailing_break(&self, node: DomHandle) -> Option<DomHandle> {
        self.last_visible_child(node)
            .filter(|&last| self.is_redundant_break(last))
    }

    fn is_redundant_break(&self, node: DomHandle) -> bool {
        self.is_break(node)
            && self.editable(node)
            && self
                .previous_visible_sibling(node)
                .is_some_and(|previous| self.inline(previous) && !self.is_break(previous))
    }

    fn move_children_preserving_ranges(
        &mut self,
        source: DomHandle,
        children: &[DomHandle],
        parent: DomHandle,
        reference: Option<DomHandle>,
        move_outer_edges: bool,
    ) -> Option<()> {
        // Selection bookmarks restore the caret, but other live ranges can
        // also point into the unwrapped subtree or at the edges of its content.
        super::bookmarks::move_children_preserving_ranges(
            self.scope,
            self.runtime_ptr,
            source,
            (parent, reference),
            children,
            move_outer_edges,
        )?;
        self.changed = true;
        Some(())
    }

    fn move_contents_and_remove(
        &mut self,
        old: DomHandle,
        parent: DomHandle,
        reference: Option<DomHandle>,
    ) -> Option<()> {
        let offset = if let Some(reference) = reference {
            self.dom().child_index(parent, reference)?
        } else {
            self.dom().child_handles(parent).count()
        } as u32;
        let children = self.dom().child_nodes(old)?;
        let count = children.len() as u32;
        self.move_children_preserving_ranges(old, &children, parent, reference, true)?;
        self.remove(old)?;
        self.follow_removed(
            old,
            Boundary {
                container: parent,
                offset,
            },
            count,
        );
        Some(())
    }

    fn replace(&mut self, node: DomHandle, tag: &str) -> Option<DomHandle> {
        let parent = self.dom().parent_node(node)?;
        let replacement = copy_editing_element(
            unsafe { &mut *self.runtime_ptr },
            self.document,
            node,
            tag,
            false,
        )?;
        self.insert(replacement, parent, Some(node))?;
        let children = self.dom().child_nodes(node)?;
        self.move_nodes(children, replacement, None)?;
        self.remove(node)?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_replaced_node(node, replacement);
        }
        Some(replacement)
    }

    fn remove_at_boundary(&mut self, node: DomHandle) -> Option<()> {
        let (before, _) = node_edges(self.dom(), node)?;
        self.remove(node)?;
        self.follow_removed(node, before, 0);
        Some(())
    }

    fn follow_removed(&mut self, old: DomHandle, destination: Boundary, count: u32) {
        let dom = unsafe { &*self.runtime_ptr }.dom_host();
        for (bookmark, after) in self.bookmarks.iter_mut().zip([false, true]) {
            bookmark.follow_removed_container(dom, old, destination, count, after);
        }
    }

    fn can_insert_block(&self, node: DomHandle) -> bool {
        std::iter::successors(Some(node), |&node| self.dom().parent_node(node))
            .take_while(|&node| node == self.host || self.editable(node))
            .any(|node| self.dom().node(node).is_some_and(allows_block))
    }

    fn can_join(&self, node: DomHandle, list: Option<&str>) -> bool {
        if !self.editable(node) {
            return false;
        }
        if let Some(list) = list {
            return list_tag(self.dom(), node) == Some(list);
        }
        self.dom().node(node).and_then(indentation_kind) == Some(IndentationKind::Simple)
    }

    fn previous_visible_sibling(&self, node: DomHandle) -> Option<DomHandle> {
        std::iter::successors(self.previous(node), |&node| self.previous(node))
            .find(|&node| self.visible(node))
    }

    fn first_visible_child(&self, node: DomHandle) -> Option<DomHandle> {
        self.dom()
            .child_handles(node)
            .find(|&node| self.visible(node))
    }

    fn last_visible_child(&self, node: DomHandle) -> Option<DomHandle> {
        self.dom()
            .child_handles_reversed(node)
            .find(|&node| self.visible(node))
    }

    fn previous(&self, node: DomHandle) -> Option<DomHandle> {
        self.dom().node(node)?.prev_sibling()
    }

    fn inline(&self, node: DomHandle) -> bool {
        is_inline_node(self.runtime(), node)
    }

    fn is_break(&self, node: DomHandle) -> bool {
        self.dom().is_html_element_named(node, "br")
    }

    fn visible(&self, node: DomHandle) -> bool {
        self.dom().node(node).is_some_and(|data| {
            if let Some(text) = data.character_data_value().filter(|_| is_space_text(data)) {
                let units = text.utf16_units();
                let Some(parent) = self.dom().parent_node(node) else {
                    return false;
                };
                collapsed_prefix(self.runtime(), parent, &units) < units.len()
            } else {
                visible_content(self.runtime(), node, data)
            }
        })
    }

    fn css_styling_enabled(&self) -> bool {
        self.dom()
            .node(self.document)
            .and_then(Node::as_document)
            .is_some_and(|document| document.css_styling_enabled())
    }

    fn set_attribute(&mut self, node: DomHandle, name: &str, value: &str) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .set_attribute_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                node,
                name,
                value,
            )
            .then_some(())?;
        self.changed = true;
        Some(())
    }

    fn remove_attribute(&mut self, node: DomHandle, name: &str) -> Option<()> {
        unsafe { &mut *self.runtime_ptr }
            .remove_attribute_ns_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                node,
                None,
                name,
            )
            .then_some(())?;
        self.changed = true;
        Some(())
    }

    fn create(&mut self, tag: &str) -> DomHandle {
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
            .then_some(())?;
        self.changed = true;
        Some(())
    }

    fn move_nodes(
        &mut self,
        nodes: impl IntoIterator<Item = DomHandle>,
        parent: DomHandle,
        before: Option<DomHandle>,
    ) -> Option<()> {
        move_editing_nodes(self.scope, self.runtime_ptr, nodes, parent, before)?;
        self.changed = true;
        Some(())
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
            .then_some(())?;
        self.changed = true;
        Some(())
    }

    fn editable(&self, node: DomHandle) -> bool {
        node != self.host && (self.is_editable)(self.runtime(), node)
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }
}

fn can_indent(node: &Node) -> bool {
    node.namespace() != Some(XHTML_NS)
        || !matches!(
            node.local_name(),
            Some(
                "caption"
                    | "col"
                    | "colgroup"
                    | "dd"
                    | "dt"
                    | "tbody"
                    | "tfoot"
                    | "thead"
                    | "tr"
                    | "td"
                    | "th"
            )
        )
}

fn allows_block(node: &Node) -> bool {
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
                    | "ul"
                    | "table"
                    | "tbody"
                    | "tfoot"
                    | "thead"
                    | "tr"
                    | "script"
                    | "style"
                    | "plaintext"
            )
        )
}

fn is_space_text(node: &Node) -> bool {
    node.is_text()
        && node.character_data_value().is_some_and(|data| {
            data.utf16_units()
                .iter()
                .all(|unit| matches!(unit, 9 | 10 | 12 | 13 | 32))
        })
}

fn inline_declarations(node: &Node) -> CssDeclarationBlock {
    node.as_element()
        .and_then(|element| element.attribute_ns("", "style"))
        .map(parse_declaration_block)
        .unwrap_or_default()
}

fn in_property_group(name: &str, group: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = if name.starts_with("--") {
        &name
    } else {
        name.strip_prefix('-')
            .and_then(|name| name.split_once('-'))
            .map_or(name.as_str(), |(_, rest)| rest)
    };
    name.strip_prefix(group)
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('-'))
}

fn indentation_property(name: &str) -> bool {
    ["margin", "padding", "border"]
        .into_iter()
        .any(|group| in_property_group(name, group))
}

#[derive(PartialEq, Eq)]
enum IndentationKind {
    Simple,
    Attributed,
}

// Some wrappers carry author styling or attributes. In that case outdent
// removes their indentation while keeping a div for the remaining attributes.
fn indentation_kind(node: &Node) -> Option<IndentationKind> {
    let element = node.as_element()?;
    if !element.is_html_element("blockquote") && !element.is_html_element("div") {
        return None;
    }
    let declarations = inline_declarations(node);
    let names = || (0..declarations.len()).filter_map(|index| declarations.item(index));
    if element.is_html_element("div") && !names().any(|name| in_property_group(&name, "margin")) {
        return None;
    }
    let simple =
        element.attributes().iter().all(|attr| {
            attr.namespace().is_empty() && matches!(attr.local_name(), "dir" | "style")
        }) && names().all(|name| indentation_property(&name));
    Some(if simple {
        IndentationKind::Simple
    } else {
        IndentationKind::Attributed
    })
}
