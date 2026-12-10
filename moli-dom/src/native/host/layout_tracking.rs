use std::{cell::Ref, collections::hash_map::Entry, sync::Arc};

use indexmap::IndexMap;

use super::*;

const MAX_TRACKED_LAYOUT_TARGETS: usize = 1_024;
const MAX_TRACKED_LAYOUT_PATH_NODES: usize = 4 * MAX_TRACKED_LAYOUT_TARGETS;

/// The strongest pending layout update at a node. Ancestor entries lead the
/// builder to dirty descendants, including descendants without their own box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayoutUpdateScope {
    Descendants,
    Node,
    Subtree,
}

/// A direct layout change, ordered by the work it requires at its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LayoutTargetChange {
    Scroll,
    Node,
    Subtree,
}

impl LayoutTargetChange {
    fn update_scope(self) -> LayoutUpdateScope {
        match self {
            Self::Scroll | Self::Node => LayoutUpdateScope::Node,
            Self::Subtree => LayoutUpdateScope::Subtree,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum LayoutInputChange {
    Native(LayoutTargetChange),
    InlineStyle(LayoutTargetChange),
    Scroll,
}

/// Inputs changed since the last successful publication of this working world.
#[derive(Debug, Clone)]
pub(super) struct TrackedLayoutChanges {
    document: DomHandle,
    root: DomHandle,
    targets: IndexMap<DomHandle, TrackedLayoutTarget>,
    svg_id_changes: Option<HashSet<(DomHandle, Arc<str>)>>,
    updates: HashMap<DomHandle, LayoutUpdateScope>,
}

#[derive(Debug, Clone, Default)]
struct TrackedLayoutTarget {
    native: Option<LayoutTargetChange>,
    inline_style: Option<LayoutTargetChange>,
    scroll: bool,
}

impl TrackedLayoutTarget {
    fn change(&self) -> LayoutTargetChange {
        self.native
            .max(self.inline_style)
            .unwrap_or(LayoutTargetChange::Scroll)
    }
}

impl TrackedLayoutChanges {
    fn mark_path(
        &mut self,
        host: &DomHost,
        target: DomHandle,
        scope: LayoutUpdateScope,
    ) -> Option<()> {
        let mut node = host.shadow_root_host(target).unwrap_or(target);
        let mut scope = scope;
        loop {
            match self.updates.entry(node) {
                Entry::Occupied(mut entry) => {
                    *entry.get_mut() = scope.max(*entry.get());
                    // This path was already recorded. A splice also records
                    // both parents, including changes to slot assignment.
                    return Some(());
                }
                Entry::Vacant(entry) => {
                    entry.insert(scope);
                }
            }
            if self.updates.len() > MAX_TRACKED_LAYOUT_PATH_NODES {
                return None;
            }
            if node == self.root {
                return Some(());
            }
            node = host.flat_tree_parent(node)?;
            scope = LayoutUpdateScope::Descendants;
        }
    }

    fn rebuild_paths(&mut self, host: &DomHost) -> Option<()> {
        self.updates.clear();
        let targets = std::mem::take(&mut self.targets);
        let result = targets.iter().try_for_each(|(&node, target)| {
            self.mark_path(host, node, target.change().update_scope())
        });
        self.targets = targets;
        result
    }
}

impl DomHost {
    /// Start collecting changes for the newly published world, or retire it.
    pub fn track_layout_changes(&self, document: Option<DomHandle>) {
        let mut tracking = self.tracked_layout_changes.borrow_mut();
        let Some((document, root)) = document.and_then(|document| {
            Some((
                document,
                self.dom.document_element_handle_for_document(document)?,
            ))
        }) else {
            *tracking = None;
            return;
        };
        if let Some(tracked) = tracking.as_mut()
            && tracked.document == document
            && tracked.root == root
        {
            tracked.targets.clear();
            tracked.updates.clear();
            tracked.svg_id_changes = Some(HashSet::new());
        } else {
            *tracking = Some(Box::new(TrackedLayoutChanges {
                document,
                root,
                targets: IndexMap::new(),
                updates: HashMap::new(),
                svg_id_changes: Some(HashSet::new()),
            }));
        }
    }

    /// A missing view requires a full review of the source tree.
    pub fn tracked_layout_updates(
        &self,
        document: DomHandle,
        root: DomHandle,
    ) -> Option<Ref<'_, HashMap<DomHandle, LayoutUpdateScope>>> {
        Ref::filter_map(self.tracked_layout_changes.borrow(), |tracking| {
            let tracked = tracking.as_ref()?;
            (tracked.document == document && tracked.root == root).then_some(&tracked.updates)
        })
        .ok()
    }

    pub fn merge_layout_style_updates(
        &self,
        document: DomHandle,
        updates: impl IntoIterator<Item = (DomHandle, LayoutUpdateScope)>,
    ) {
        let mut tracking = self.tracked_layout_changes.borrow_mut();
        if let Some(tracked) = tracking
            .as_mut()
            .filter(|tracked| tracked.document == document)
        {
            for (target, scope) in updates {
                if tracked.mark_path(self, target, scope).is_none() {
                    *tracking = None;
                    break;
                }
            }
        }
    }

    /// Direct changes since publication, including their subtree scope.
    pub fn tracked_layout_targets(
        &self,
        document: DomHandle,
    ) -> Option<Vec<(DomHandle, LayoutTargetChange)>> {
        self.tracked_layout_changes
            .borrow()
            .as_ref()
            .filter(|tracked| tracked.document == document)
            .map(|tracked| {
                tracked
                    .targets
                    .iter()
                    .map(|(&node, target)| (node, target.change()))
                    .collect()
            })
    }

    pub fn tracked_svg_id_changes(
        &self,
        document: DomHandle,
    ) -> Option<Vec<(DomHandle, Arc<str>)>> {
        let tracking = self.tracked_layout_changes.borrow();
        let tracking = tracking
            .as_ref()
            .filter(|tracked| tracked.document == document)?;
        Some(tracking.svg_id_changes.as_ref()?.iter().cloned().collect())
    }

    pub(super) fn record_tracked_svg_id(&self, document: DomHandle, scope: DomHandle, id: &str) {
        const MAX_TRACKED_IDS: usize = 1_024;

        let mut tracking = self.tracked_layout_changes.borrow_mut();
        if let Some(tracked) = tracking
            .as_mut()
            .filter(|tracked| tracked.document == document)
            && let Some(changes) = &mut tracked.svg_id_changes
        {
            changes.insert((scope, Arc::from(id)));
            if changes.len() > MAX_TRACKED_IDS {
                tracked.svg_id_changes = None;
            }
        }
    }

    pub(super) fn forget_tracked_svg_id_changes(&self) {
        if let Some(tracked) = self.tracked_layout_changes.borrow_mut().as_mut() {
            tracked.svg_id_changes = None;
        }
    }

    pub(in crate::native::host) fn record_svg_id_subtree_change(
        &self,
        parent: DomHandle,
        roots: &[DomHandle],
    ) {
        let Some(document) = self.layout_document_for_mutation_target(parent) else {
            return;
        };
        if !self
            .tracked_layout_changes
            .borrow()
            .as_ref()
            .is_some_and(|tracked| tracked.document == document && tracked.svg_id_changes.is_some())
        {
            return;
        }
        let Some(scope) = self.author_tree_scope(parent) else {
            return;
        };
        for &root in roots {
            self.visit_subtree_id_bindings(root, scope, |scope, id| {
                self.record_tracked_svg_id(document, scope, id);
            });
        }
    }

    pub fn tracked_layout_changes_are_inline_style_only(&self, document: DomHandle) -> bool {
        self.tracked_layout_changes
            .borrow()
            .as_ref()
            .is_some_and(|tracked| {
                tracked.document == document
                    && tracked
                        .targets
                        .values()
                        .all(|target| target.native.is_none())
                    && tracked
                        .targets
                        .values()
                        .any(|target| target.inline_style.is_some())
            })
    }

    pub fn note_tracked_scroll_target(&self, target: DomHandle) {
        self.note_tracked_target(target, LayoutInputChange::Scroll);
    }

    pub fn consume_tracked_inline_style_changes(&self, document: DomHandle) {
        let mut tracking = self.tracked_layout_changes.borrow_mut();
        if let Some(tracked) = tracking
            .as_mut()
            .filter(|tracked| tracked.document == document)
        {
            tracked.targets.retain(|_, target| {
                target.inline_style = None;
                target.native.is_some() || target.scroll
            });
            if tracked.rebuild_paths(self).is_none() {
                *tracking = None;
            }
        }
    }

    pub fn note_tracked_inline_style_target(&self, target: DomHandle) {
        self.note_tracked_target(
            target,
            LayoutInputChange::InlineStyle(LayoutTargetChange::Subtree),
        );
    }

    pub fn note_tracked_resource_target(&self, target: DomHandle) {
        self.note_tracked_target(target, LayoutInputChange::Native(LayoutTargetChange::Node));
    }

    pub(super) fn note_tracked_layout_subtree(&self, target: DomHandle) {
        self.note_tracked_target(
            target,
            LayoutInputChange::Native(LayoutTargetChange::Subtree),
        );
    }

    fn note_tracked_target(&self, target: DomHandle, change: LayoutInputChange) {
        if self.tracked_layout_changes.borrow().is_some()
            && let Some(document) = self.layout_document_for_mutation_target(target)
        {
            self.record_tracked_layout_target(document, target, change);
        }
    }

    /// Inline SVG source construction reads the style attribute, including on
    /// HTML descendants inside a foreignObject.
    fn layout_uses_inline_style_attribute(&self, handle: DomHandle) -> bool {
        const HTML: &str = "http://www.w3.org/1999/xhtml";
        const SVG: &str = "http://www.w3.org/2000/svg";
        self.element(handle)
            .is_none_or(|element| element.namespace() != HTML)
            || std::iter::successors(self.parent_node(handle), |&node| self.parent_node(node)).any(
                |node| {
                    self.element(node)
                        .is_some_and(|element| element.namespace() == SVG)
                },
            )
    }

    pub(super) fn record_tracked_layout_target(
        &self,
        document: DomHandle,
        target: DomHandle,
        change: LayoutInputChange,
    ) {
        let mut tracking = self.tracked_layout_changes.borrow_mut();
        if let Some(tracked) = tracking
            .as_mut()
            .filter(|tracked| tracked.document == document)
        {
            let input = tracked.targets.entry(target).or_default();
            match change {
                LayoutInputChange::InlineStyle(change)
                    if !self.layout_uses_inline_style_attribute(target) =>
                {
                    input.inline_style = input.inline_style.max(Some(change));
                }
                LayoutInputChange::Native(change) | LayoutInputChange::InlineStyle(change) => {
                    input.native = input.native.max(Some(change));
                }
                LayoutInputChange::Scroll => input.scroll = true,
            }
            let scope = input.change().update_scope();
            if tracked.targets.len() > MAX_TRACKED_LAYOUT_TARGETS
                || tracked.mark_path(self, target, scope).is_none()
            {
                *tracking = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_tracking_records_both_flat_tree_locations_of_a_moved_subtree() {
        let mut host = DomHost::from_dom(NativeDom::new_html(Url::parse("about:blank").unwrap()));
        let document = host.document_handle();
        let root = host.create_element("main");
        let old_parent = host.create_element("section");
        let new_parent = host.create_element("section");
        let wrapper = host.create_element("span");
        let text = host.create_text_node("text");
        assert!(host.append_child(document, root));
        assert!(host.append_child(root, old_parent));
        assert!(host.append_child(root, new_parent));
        assert!(host.append_child(old_parent, wrapper));
        assert!(host.append_child(wrapper, text));
        assert!(host.tracked_layout_updates(document, root).is_none());

        host.track_layout_changes(Some(document));
        host.note_tracked_scroll_target(text);
        host.note_tracked_scroll_target(wrapper);
        assert!(host.append_child(new_parent, wrapper));
        host.note_tracked_resource_target(wrapper);
        let targets = host
            .tracked_layout_targets(document)
            .unwrap()
            .into_iter()
            .collect::<HashMap<_, _>>();
        assert_eq!(targets[&old_parent], LayoutTargetChange::Node);
        assert_eq!(targets[&new_parent], LayoutTargetChange::Node);
        assert_eq!(targets[&wrapper], LayoutTargetChange::Subtree);
        assert_eq!(targets[&text], LayoutTargetChange::Scroll);
        host.merge_layout_style_updates(document, [(new_parent, LayoutUpdateScope::Subtree)]);
        {
            let updates = host.tracked_layout_updates(document, root).unwrap();
            assert_eq!(updates[&root], LayoutUpdateScope::Descendants);
            assert_eq!(updates[&old_parent], LayoutUpdateScope::Node);
            assert_eq!(updates[&new_parent], LayoutUpdateScope::Subtree);
            assert_eq!(updates[&wrapper], LayoutUpdateScope::Subtree);
            assert_eq!(updates[&text], LayoutUpdateScope::Node);
        }

        let other = host.create_detached_html_document();
        let other_root = host.create_element("main");
        assert!(host.append_child(other, other_root));
        assert!(host.append_child(other_root, wrapper));
        assert!(host.tracked_layout_updates(other, other_root).is_none());

        host.track_layout_changes(Some(other));
        assert!(host.tracked_layout_updates(document, root).is_none());
        assert!(
            host.tracked_layout_updates(other, other_root)
                .unwrap()
                .is_empty()
        );
        host.track_layout_changes(None);
        assert!(host.tracked_layout_updates(other, other_root).is_none());
    }

    #[test]
    fn manual_slot_assignment_marks_both_slots_for_subtree_review() {
        let mut host = DomHost::from_dom(NativeDom::new_html(Url::parse("about:blank").unwrap()));
        let document = host.document_handle();
        let root = host.create_element("main");
        assert!(host.append_child(document, root));
        let mut init = ShadowRootInit::new("open");
        init.set_slot_assignment("manual");
        let shadow = host.attach_shadow_root_with_init(root, init).unwrap();
        let first = host.create_element("slot");
        let second = host.create_element("slot");
        let assigned = host.create_text_node("assigned");
        assert!(host.append_child(shadow, first));
        assert!(host.append_child(shadow, second));
        assert!(host.append_child(root, assigned));
        assert_eq!(
            host.assign_nodes_to_slot(first, vec![assigned])
                .slots()
                .assignment_changes()
                .len(),
            1
        );
        let before = host.document_layout_version(document);

        host.track_layout_changes(Some(document));
        assert_eq!(
            host.assign_nodes_to_slot(second, vec![assigned])
                .slots()
                .assignment_changes()
                .len(),
            2
        );
        assert!(host.document_layout_version(document) > before);
        let updates = host.tracked_layout_updates(document, root).unwrap();
        assert_eq!(updates[&first], LayoutUpdateScope::Subtree);
        assert_eq!(updates[&second], LayoutUpdateScope::Subtree);
    }
}
