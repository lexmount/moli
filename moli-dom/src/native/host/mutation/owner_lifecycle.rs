use crate::native::host::StylesheetCandidateChanges;
use crate::native::oilpan::Splice;
use crate::native::{NativeDom, NativeNodeId, Node, NodeRef, NodeType};

#[derive(Clone, Copy)]
enum StylesheetCandidateRegistryMutation {
    None,
    Register,
    Unregister,
}

#[derive(Default)]
pub(in crate::native::host) struct OwnerLifecycleChanges {
    stylesheet_candidates: StylesheetCandidateChanges,
    stylesheet_owners: Vec<NativeNodeId>,
    contains_base_state_owner: bool,
}

impl OwnerLifecycleChanges {
    fn merge(&mut self, other: Self) {
        self.stylesheet_candidates
            .merge(other.stylesheet_candidates);
        self.stylesheet_owners.extend(other.stylesheet_owners);
        self.contains_base_state_owner |= other.contains_base_state_owner;
    }
}

struct OwnerLifecycleTraversal {
    registry_mutation: StylesheetCandidateRegistryMutation,
    scope_anchor: Option<NativeNodeId>,
    candidate_tree_scope: Option<NativeNodeId>,
    collect_stylesheet_owners: bool,
    detect_base_state_owner: bool,
    // Internal detach/insert phases of a validated moveBefore() operation.
    is_atomic_move: bool,
    reconnecting: bool,
    changes: OwnerLifecycleChanges,
}

impl OwnerLifecycleTraversal {
    // The parent remains in the original tree during removal. On insertion
    // the root is already linked into its new tree. Resolve at most once.
    fn candidate_scope(&mut self, dom: &NativeDom) -> Option<NativeNodeId> {
        if let Some(anchor) = self.scope_anchor.take() {
            self.candidate_tree_scope = dom.stylesheet_candidate_tree_scope_for_node(anchor);
        }
        self.candidate_tree_scope
    }

    fn new(
        registry_mutation: StylesheetCandidateRegistryMutation,
        scope_anchor: Option<NativeNodeId>,
        collect_stylesheet_owners: bool,
        detect_base_state_owner: bool,
    ) -> Self {
        Self {
            registry_mutation,
            scope_anchor,
            candidate_tree_scope: None,
            collect_stylesheet_owners,
            detect_base_state_owner,
            is_atomic_move: false,
            reconnecting: false,
            changes: OwnerLifecycleChanges::default(),
        }
    }
}

/// Only a synchronous, validated splice may consume this result. A move
/// that was already inspected with the removal facts should not need a
/// second walk of the same light descendants to establish eligibility.
#[derive(Clone, Copy, Default)]
pub(super) enum Relink {
    #[default]
    Unchecked,
    Retarget,
    Unchanged {
        document: NativeNodeId,
        connected: bool,
    },
}

impl Relink {
    pub(super) fn observe(&mut self, node: NodeRef<'_>) {
        match *self {
            Self::Retarget => return,
            Self::Unchecked => {
                if let Some(document) = node.owner_document().map(NodeRef::id) {
                    *self = Self::Unchanged {
                        document,
                        connected: node.flags().connected(),
                    };
                } else {
                    *self = Self::Retarget;
                }
            }
            Self::Unchanged { .. } => {}
        }
        if let Self::Unchanged {
            document,
            connected,
        } = *self
            && !NativeDom::can_relink_node(node, document, connected)
        {
            *self = Self::Retarget;
        }
    }

    fn permits(
        self,
        dom: &NativeDom,
        root: NativeNodeId,
        document: NativeNodeId,
        connected: bool,
    ) -> bool {
        match self {
            Self::Unchecked => dom.can_relink_in_document(root, document, connected),
            Self::Retarget => false,
            Self::Unchanged {
                document: previous,
                connected: was_connected,
            } => previous == document && was_connected == connected,
        }
    }
}

impl NativeDom {
    pub(super) fn update_top_layer(
        &mut self,
        owner: Option<NativeNodeId>,
        handle: NativeNodeId,
        open: bool,
    ) {
        if let Some(document) = owner
            .and_then(|document| self.node_mut(document))
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.update_top_layer(handle, open);
        }
    }

    pub(crate) fn set_dialog_modal(&mut self, handle: NativeNodeId, modal: bool) -> bool {
        let owner_document = self.node(handle).and_then(Node::owner_document);
        let did_change = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.set_dialog_modal(modal));
        if did_change {
            self.update_top_layer(owner_document, handle, modal);
        }
        did_change
    }

    pub(crate) fn insert_before_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    ) -> Option<StylesheetCandidateChanges> {
        self.insert_before_with_relink(
            parent,
            child,
            reference_child,
            false,
            Relink::Unchecked,
            None,
        )
    }

    /// The complete fragment passed preflight. Its children are already
    /// detached and there is no source stylesheet registry to unregister.
    /// Keep the interior sibling links and visit each subtree in its final
    /// location, before the caller publishes the accumulated effects.
    fn commit_detached_fragment(
        &mut self,
        parent: NativeNodeId,
        fragment: NativeNodeId,
        roots: &[NativeNodeId],
        reference: Option<NativeNodeId>,
    ) -> OwnerLifecycleChanges {
        let parent_ref = self.node_ref(parent).expect("validated insertion parent");
        let target = parent_ref.value();
        let owner = if target.is_document() {
            Some(parent)
        } else {
            target.owner_document()
        };
        let connected = target.is_connected();
        // A detached staging tree can move to an unscoped container without
        // a single metadata write. Verify every light descendant via strong
        // edges before splicing. A windowless Document or detached shadow
        // tree still has a scope and must register stylesheet and meta owners.
        let unchanged = !connected
            && self
                .stylesheet_candidate_tree_scope_for_ref(parent_ref)
                .is_none()
            && ((self.parsed_fragment_children(fragment).is_some()
                && self
                    .node(fragment)
                    .is_some_and(|node| node.owner_document() == owner))
                || self
                    .light_subtree_refs(fragment, false)
                    .all(|node| node.has_tree_state(owner, false, false)));
        self.splice_fragment(parent, fragment, roots, reference);
        if unchanged {
            return OwnerLifecycleChanges::default();
        }
        self.retarget_subtrees_and_register_stylesheet_candidates(
            roots, owner, connected, connected, false, true,
        )
    }

    /// The host already captured a fragment's roots for mutation effects.
    /// This synchronous step cannot reenter script or change those roots
    /// before validation. Direct NativeDom callers still collect them here.
    pub(super) fn insert_before_with_relink(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        mut reference_child: Option<NativeNodeId>,
        is_atomic_move: bool,
        relink: Relink,
        captured: Option<&[NativeNodeId]>,
    ) -> Option<StylesheetCandidateChanges> {
        let parent_ref = self.node_ref(parent)?;
        let parent_type = parent_ref.value().node_type();
        let child_ref = self.node_ref(child)?;
        let child_node = child_ref.value();
        if !Self::can_insert_child_type(parent_type, child_node.node_type())
            || self.is_host_including_inclusive_ancestor_ref(child_ref, parent_ref)
        {
            return None;
        }
        if let Some(reference) = reference_child {
            if self.parent_node(reference) != Some(parent) {
                return None;
            }
            if reference == child {
                // DOM pre-insert changes a self-reference to the node's next
                // sibling before adopting (and therefore removing) the node.
                // This is observable through MutationObserver and DOMDebugger.
                reference_child = child_node.next_sibling();
            }
        }
        if let Some(fragment) = child_node.data().as_document_fragment() {
            // The host-including ancestor check above covers the whole fragment:
            // any path up through a direct child also reaches the fragment.
            // An unedited ordinary parser fragment contains only elements
            // and text. The destination must accept both before this proof
            // can replace the per-child type checks (notably for Document).
            let mut collected = Vec::new();
            let ordinary = captured.is_some()
                && Self::can_insert_child_type(parent_type, NodeType::Element)
                && Self::can_insert_child_type(parent_type, NodeType::Text)
                && self.parsed_fragment_children(child).is_some();
            if !ordinary {
                for root in child_ref.children() {
                    let node = root.data();
                    if node.is_document_fragment()
                        || !Self::can_insert_child_type(parent_type, node.node_type())
                    {
                        return None;
                    }
                    if captured.is_none() {
                        collected.push(root.id());
                    }
                }
            }
            let fragment_children = captured.unwrap_or(&collected);
            debug_assert!(
                child_ref
                    .children()
                    .map(NodeRef::id)
                    .eq(fragment_children.iter().copied())
            );

            let changes = if !fragment_children.is_empty()
                && !is_atomic_move
                && fragment.host().is_none()
                && !child_node.is_connected()
                && self
                    .stylesheet_candidate_tree_scope_for_ref(child_ref)
                    .is_none()
            {
                self.commit_detached_fragment(parent, child, fragment_children, reference_child)
            } else {
                let mut changes = OwnerLifecycleChanges::default();
                for &fragment_child in fragment_children {
                    changes.merge(self.commit_validated_non_fragment_insertion(
                        parent,
                        fragment_child,
                        reference_child,
                        false,
                        is_atomic_move,
                        Relink::Unchecked,
                    ));
                }
                changes
            };
            if !changes.stylesheet_candidates.registered().is_empty()
                && let Some(tree_scope) = self.stylesheet_candidate_tree_scope_for_node(parent)
            {
                self.register_stylesheet_candidates(
                    tree_scope,
                    changes.stylesheet_candidates.registered(),
                );
            }
            if changes.contains_base_state_owner
                && let Some(document) = self.document_tree_owner(parent)
            {
                self.process_base_element(document, false);
            }
            return Some(changes.stylesheet_candidates);
        }

        Some(
            self.commit_validated_non_fragment_insertion(
                parent,
                child,
                reference_child,
                true,
                is_atomic_move,
                relink,
            )
            .stylesheet_candidates,
        )
    }

    /// Commit one insertion after the complete operation has passed preflight.
    ///
    /// Keeping this path infallible prevents a DocumentFragment batch from
    /// returning after only a prefix of its children has moved.
    fn commit_validated_non_fragment_insertion(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
        commit_candidate_registration: bool,
        is_atomic_move: bool,
        relink: Relink,
    ) -> OwnerLifecycleChanges {
        debug_assert!(self.can_have_children(parent));
        debug_assert!(self.node(child).is_some_and(|node| {
            !node.data().is_document_fragment()
                && self.node(parent).is_some_and(|parent| {
                    Self::can_insert_child_type(parent.node_type(), node.node_type())
                })
        }));
        debug_assert!(
            reference_child.is_none()
                || reference_child.is_some_and(|reference_child| {
                    self.parent_node(reference_child) == Some(parent) && reference_child != child
                })
        );

        let target = self.node(parent).expect("validated insertion parent");
        let owner_document = if target.is_document() {
            Some(parent)
        } else {
            target.owner_document()
        };
        let parent_connected = target.is_connected();
        let mut changes = if let Some(from) = self.parent_node(child) {
            if let Some(document) = owner_document
                && relink.permits(self, child, document, parent_connected)
            {
                // Only combine the link writes. Ordinary moves still deliver
                // removal and insertion effects, even in a windowless document.
                self.splice(
                    parent,
                    child,
                    Splice::MoveBefore {
                        from,
                        anchor: reference_child,
                    },
                );
                return OwnerLifecycleChanges::default();
            }
            self.detach_linked_children(
                from,
                &[child],
                is_atomic_move,
                owner_document.filter(|_| parent_connected),
            )
        } else {
            OwnerLifecycleChanges::default()
        };
        self.link_child_before(parent, child, reference_child);

        let inserted_changes = self.retarget_subtree_and_register_stylesheet_candidates(
            child,
            owner_document,
            parent_connected,
            parent_connected,
            commit_candidate_registration,
            true,
        );
        let inserted_base_state_owner = inserted_changes.contains_base_state_owner;
        changes.merge(inserted_changes);
        if commit_candidate_registration
            && inserted_base_state_owner
            && let Some(document) = self.document_tree_owner(child)
        {
            self.process_base_element(document, false);
        }
        changes
    }

    // Only coalesce the two structural splices if neither lifecycle walk
    // would have work to do. Host mutation effects still run in full. Keep
    // both phases for candidates, base processing, referrer delivery, image
    // connection steps, modal teardown and changes of document or scope.
    fn can_relink_in_document(
        &self,
        root: NativeNodeId,
        document: NativeNodeId,
        parent_connected: bool,
    ) -> bool {
        // Check the flags the insertion would install on each light descendant.
        // A detached shadow tree can still have a stylesheet registry, so the
        // exclusions below apply regardless of connectivity.
        self.light_subtree_refs(root, true)
            .all(|node| Self::can_relink_node(node, document, parent_connected))
    }

    fn can_relink_node(entry: NodeRef<'_>, document: NativeNodeId, parent_connected: bool) -> bool {
        if !entry.has_tree_state(Some(document), parent_connected, parent_connected) {
            return false;
        }
        if !entry.is_element() || entry.existing_id().is_none() {
            // Unpublished nodes have no registration or lifecycle state.
            // An ownership or connectivity change failed the guard above.
            return true;
        }
        let node = entry.value();
        !Self::is_stylesheet_candidate(node)
            && !Self::is_base_state_owner(node)
            && !node.is_html_element_named("meta")
            && !node.is_html_element_named("img")
            && !node
                .as_element()
                .is_some_and(|element| element.dialog_modal())
    }

    // Structural operations only. The caller validates the insertion and
    // handles any change in ownership, connectivity or tree scope.
    pub(in crate::native::host) fn link_child_before(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    ) {
        self.splice(parent, child, Splice::InsertBefore(reference_child));

        if reference_child.is_some()
            && self
                .node(parent)
                .is_some_and(|node| node.last_child().is_none())
        {
            self.node_mut(parent)
                .expect("parent must exist")
                .set_last_child(Some(child));
        }
    }

    pub(crate) fn remove_child_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
    ) -> Option<StylesheetCandidateChanges> {
        if self.parent_node(child) != Some(parent) {
            return None;
        }
        Some(self.remove_linked_children_with_stylesheet_candidate_changes(parent, &[child], false))
    }

    pub(super) fn remove_linked_children_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        children: &[NativeNodeId],
        is_atomic_move: bool,
    ) -> StylesheetCandidateChanges {
        self.detach_linked_children(parent, children, is_atomic_move, None)
            .stylesheet_candidates
    }

    pub(crate) fn detach_from_parent_with_stylesheet_candidate_changes(
        &mut self,
        child: NativeNodeId,
    ) -> StylesheetCandidateChanges {
        let Some(parent) = self.parent_node(child) else {
            return StylesheetCandidateChanges::default();
        };
        self.detach_linked_children(parent, &[child], false, None)
            .stylesheet_candidates
    }

    // Either one linked child or the complete, validated sibling chain.
    // Siblings share the same node document and original tree scope.
    fn detach_linked_children(
        &mut self,
        parent: NativeNodeId,
        children: &[NativeNodeId],
        is_atomic_move: bool,
        reconnect_document: Option<NativeNodeId>,
    ) -> OwnerLifecycleChanges {
        let owner_document = self.node(children[0]).and_then(Node::owner_document);
        if let &[child] = children {
            self.splice(parent, child, Splice::Remove);
        } else {
            self.unlink_all_children(parent, children);
        }
        let mut traversal = OwnerLifecycleTraversal::new(
            StylesheetCandidateRegistryMutation::Unregister,
            Some(parent),
            false,
            true,
        );
        traversal.is_atomic_move = is_atomic_move;
        traversal.reconnecting =
            reconnect_document.is_some() && reconnect_document == owner_document;
        self.retarget_owner_lifecycle_subtrees(
            children,
            owner_document,
            false,
            false,
            &mut traversal,
        );
        let mut changes = traversal.changes;
        if let Some(scope) = traversal.candidate_tree_scope {
            self.unregister_stylesheet_candidates(
                scope,
                changes.stylesheet_candidates.unregistered(),
            );
        }
        if changes.contains_base_state_owner {
            if let Some(document) = self.document_tree_owner(parent) {
                self.process_base_element(document, false);
            } else {
                changes.contains_base_state_owner = false;
            }
        }
        changes
    }

    pub(crate) fn mark_subtree_tree_scope_collecting_stylesheet_owners(
        &mut self,
        node_id: NativeNodeId,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
    ) -> Vec<NativeNodeId> {
        let mut traversal = OwnerLifecycleTraversal::new(
            StylesheetCandidateRegistryMutation::None,
            None,
            true,
            false,
        );
        self.retarget_owner_lifecycle_subtrees(
            &[node_id],
            owner_document,
            connected,
            in_document_tree,
            &mut traversal,
        );
        traversal.changes.stylesheet_owners
    }

    pub(crate) fn mark_subtree_tree_scope_preserving_stylesheet_candidates(
        &mut self,
        node_id: NativeNodeId,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
    ) {
        let mut traversal = OwnerLifecycleTraversal::new(
            StylesheetCandidateRegistryMutation::None,
            None,
            false,
            false,
        );
        self.retarget_owner_lifecycle_subtrees(
            &[node_id],
            owner_document,
            connected,
            in_document_tree,
            &mut traversal,
        );
    }

    pub(in crate::native::host) fn retarget_subtree_and_register_stylesheet_candidates(
        &mut self,
        root: NativeNodeId,
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
        commit_registration: bool,
        detect_base_state_owner: bool,
    ) -> OwnerLifecycleChanges {
        self.retarget_subtrees_and_register_stylesheet_candidates(
            &[root],
            owner_document,
            connected,
            in_document_tree,
            commit_registration,
            detect_base_state_owner,
        )
    }

    fn retarget_subtrees_and_register_stylesheet_candidates(
        &mut self,
        roots: &[NativeNodeId],
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
        commit_registration: bool,
        detect_base_state_owner: bool,
    ) -> OwnerLifecycleChanges {
        let mut traversal = OwnerLifecycleTraversal::new(
            StylesheetCandidateRegistryMutation::Register,
            Some(roots[0]),
            false,
            detect_base_state_owner,
        );
        self.retarget_owner_lifecycle_subtrees(
            roots,
            owner_document,
            connected,
            in_document_tree,
            &mut traversal,
        );
        if commit_registration && let Some(tree_scope) = traversal.candidate_tree_scope {
            self.register_stylesheet_candidates(
                tree_scope,
                traversal.changes.stylesheet_candidates.registered(),
            );
        }
        traversal.changes
    }

    fn retarget_owner_lifecycle_subtrees(
        &mut self,
        roots: &[NativeNodeId],
        owner_document: Option<NativeNodeId>,
        connected: bool,
        in_document_tree: bool,
        traversal: &mut OwnerLifecycleTraversal,
    ) {
        // Drain each subtree before taking the next root. Leaf-only walks
        // never need to allocate a stack, even for a multi-root fragment.
        let mut roots = roots
            .iter()
            .map(|&root| (root, owner_document, connected, in_document_tree, true));
        // Keep one pending item inline. Single-child chains (including an
        // element with text) never need the spill stack.
        let mut next = None;
        let mut stack = Vec::new();
        while let Some((handle, owner_document, connected, in_document_tree, track_candidates)) =
            next.take().or_else(|| stack.pop()).or_else(|| roots.next())
        {
            let cursor = self.node_ref(handle).expect("node must exist");
            let current = cursor.value();
            let registry_mutation = if track_candidates {
                traversal.registry_mutation
            } else {
                StylesheetCandidateRegistryMutation::None
            };
            let maintains_candidates = traversal.collect_stylesheet_owners
                || !matches!(registry_mutation, StylesheetCandidateRegistryMutation::None);
            let is_candidate = maintains_candidates && Self::is_stylesheet_candidate(current);
            if is_candidate {
                if traversal.collect_stylesheet_owners {
                    traversal.changes.stylesheet_owners.push(handle);
                }
                match registry_mutation {
                    StylesheetCandidateRegistryMutation::None => {}
                    StylesheetCandidateRegistryMutation::Register => {
                        if let Some(tree_scope) = traversal.candidate_scope(self) {
                            traversal
                                .changes
                                .stylesheet_candidates
                                .record_registered(handle, tree_scope);
                        }
                    }
                    StylesheetCandidateRegistryMutation::Unregister => {
                        if let Some(tree_scope) = traversal.candidate_scope(self) {
                            traversal
                                .changes
                                .stylesheet_candidates
                                .record_unregistered(handle, tree_scope);
                        }
                    }
                }
            }
            if track_candidates
                && traversal.detect_base_state_owner
                && Self::is_base_state_owner(current)
            {
                traversal.changes.contains_base_state_owner = true;
            }
            let changes_document = current.owner_document() != owner_document;
            let adopted_contents = changes_document
                .then(|| self.template_contents_fragment(handle))
                .flatten();
            let close_modal = !traversal.is_atomic_move
                && current.is_connected()
                && (!connected || changes_document)
                && current
                    .as_element()
                    .is_some_and(|element| element.dialog_modal());
            let deliver_meta = matches!(
                traversal.registry_mutation,
                StylesheetCandidateRegistryMutation::Register
            ) && current.is_html_element_named("meta");
            let changes_state = changes_document
                || current.is_connected() != connected
                || current.flags().in_document_tree() != in_document_tree;
            // An infallible same-document move cannot publish or run script
            // between splices. Keep the disconnect notifications, but avoid
            // writing a transient false flag and pinning every descendant.
            // Images need the actual transition for their insertion steps.
            let defer_disconnect = traversal.reconnecting
                && track_candidates
                && current.is_connected()
                && !changes_document
                && !current.is_html_element_named("img");
            // Follow the chain while the native nodes are borrowed. Only IDs
            // survive the writes below, which may detach a COW chunk.
            let mut push = |item| {
                if let Some(pending) = next.replace(item) {
                    stack.push(pending);
                }
            };
            if current.can_have_children() {
                let mut child = cursor.last_child();
                while let Some(entry) = child {
                    // A non-container leaf with unchanged ownership has no
                    // candidate registration or lifecycle action. Any real
                    // adoption or connectivity change still takes the full path.
                    if !entry.can_have_children()
                        && entry.has_tree_state(owner_document, connected, in_document_tree)
                    {
                        child = entry.previous_sibling();
                        continue;
                    }
                    push((
                        entry.id(),
                        owner_document,
                        connected,
                        in_document_tree,
                        track_candidates,
                    ));
                    child = entry.previous_sibling();
                }
            }
            if close_modal {
                // Remove the modal opening from the old document before adoption.
                self.set_dialog_modal(handle, false);
            }
            if changes_state && !defer_disconnect {
                let node = self.node_mut(handle).expect("node must exist");
                if connected
                    && !node.is_connected()
                    && let Some(element) = node.data_mut().as_element_mut()
                {
                    element.connect_image_presentation();
                }
                node.set_tree_scope(owner_document, connected, in_document_tree);
            }
            // Deliver metadata after installing its actual Document ancestry,
            // including windowless documents whose connected flag is false.
            if deliver_meta && traversal.candidate_scope(self).is_some() {
                self.note_meta_csp_candidate(handle);
                self.process_meta_referrer(handle);
            }
            if let Some(document) = owner_document
                && let Some(contents) = adopted_contents
            {
                let document = self.appropriate_template_contents_owner_document(document);
                push((contents, Some(document), false, false, false));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::DomHost;

    fn test_host() -> DomHost {
        DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://relink.test/").unwrap(),
        ))
    }

    #[test]
    fn detached_relink_checks_the_whole_light_tree_but_not_its_siblings() {
        let mut host = test_host();
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        let root = host.create_element("section");
        let inner = host.create_element("p");
        let text = host.create_text_node("text");
        let outside = host.create_element("style");
        assert!(host.append_child(inner, text));
        assert!(host.append_child(root, inner));
        assert!(host.append_child(fragment, root));
        assert!(host.append_child(fragment, outside));
        assert!(host.dom().can_relink_in_document(root, document, false));
        assert!(!host.dom().can_relink_in_document(root, document, true));
        for tag in ["style", "link", "meta", "img"] {
            let special = host.create_element(tag);
            assert!(host.append_child(inner, special));
            assert!(!host.dom().can_relink_in_document(root, document, false));
            assert!(host.remove_child(inner, special));
        }
        let other = host.create_detached_html_document();
        assert!(!host.dom().can_relink_in_document(root, other, false));
        let target = host.create_document_fragment_for_document(other);
        assert!(host.append_child(target, root));
        for node in [root, inner, text] {
            assert_eq!(host.owner_document_handle(node), Some(other));
        }
        assert_eq!(host.first_child(fragment), Some(outside));
        assert_eq!(host.owner_document_handle(outside), Some(document));
    }

    #[test]
    fn detached_reparent_transfers_nested_styles_between_shadow_scopes() {
        let mut host = test_host();
        let left = host.create_element("div");
        let right = host.create_element("div");
        let first = host.attach_shadow_root(left, "closed").unwrap();
        let second = host.attach_shadow_root(right, "open").unwrap();
        let root = host.create_element("section");
        let style = host.create_element("style");
        assert!(host.append_child(root, style));
        assert!(host.append_child(first, root));
        let before = host.stylesheet_candidate_handles_for_tree_scope(first);
        assert_eq!(before.as_slice(), [style]);
        assert!(host.append_child(second, root));
        assert!(!host.is_connected(style));
        assert!(
            host.stylesheet_candidate_handles_for_tree_scope(first)
                .is_empty()
        );
        assert_eq!(
            host.stylesheet_candidate_handles_for_tree_scope(second)
                .as_slice(),
            [style]
        );
        assert_eq!(before.as_slice(), [style]);
    }
    #[test]
    fn captured_parser_roots_preserve_ordered_child_list_records_and_style_inputs() {
        use crate::native::{DomMutationRecordKind, ParserFragment};
        let mut host = test_host();
        let document = host.document_handle();
        let target = host.create_element("div");
        let anchor = host.create_element("span");
        assert!(host.append_child(target, anchor));
        let fragment = host.create_document_fragment();
        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |parser| {
                for _ in 0..257 {
                    parser.start("span", &[]);
                    parser.text("item");
                    parser.end();
                }
            }
        ));
        host.set_mutation_observer_records_enabled(true);
        let captured = host.fragment_insertion_roots(fragment).unwrap();
        assert_eq!(captured.roots().len(), 257);
        assert!(captured.is_current(&host, fragment));
        assert!(host.fragment_insertion_roots(target).is_none());
        let effects = host.append_fragment_effects(target, fragment, &captured);
        assert!(effects.did_change());
        assert!(!captured.is_current(&host, fragment));
        assert!(host.first_child(fragment).is_none());
        assert!(
            host.child_handles(target)
                .skip(1)
                .eq(captured.roots().iter().copied())
        );
        let records = effects.observer_records().records();
        assert_eq!(records.len(), 2);
        let DomMutationRecordKind::ChildList(removed) = records[0].kind() else {
            panic!("expected fragment removal")
        };
        let DomMutationRecordKind::ChildList(added) = records[1].kind() else {
            panic!("expected insertion")
        };
        assert_eq!(removed.target(), fragment);
        assert_eq!(removed.removed_nodes(), captured.roots());
        assert_eq!(added.target(), target);
        assert_eq!(added.added_nodes(), captured.roots());
        assert_eq!(added.previous_sibling(), Some(anchor));
        assert_eq!(added.next_sibling(), None);
        let styles = effects.style().child_list_mutations();
        assert!(styles.iter().any(
            |change| change.target() == fragment && change.removed_nodes() == captured.roots()
        ));
        assert!(styles.iter().any(|change| change.target() == target && change.added_nodes() == captured.roots()));
    }

    #[test]
    fn fragment_capture_rejects_other_stores_other_fragments_and_silent_writes() {
        let mut host = test_host();
        let other = host.create_detached_html_document();
        let target = host.create_document_fragment_for_document(other);
        let fragment = host.create_document_fragment();
        let second = host.create_document_fragment();
        let old = host.create_element("section");
        let replacement = host.create_element("i");
        let late = host.create_text_node("late");
        assert!(host.append_child(fragment, old));
        assert!(host.append_child(second, replacement));
        let captured = host.fragment_insertion_roots(fragment).unwrap();
        let mut copied = DomHost::from_dom(host.dom().clone());
        assert!(!captured.is_current(&copied, fragment));
        assert!(!captured.is_current(&host, second));
        let other_capture = copied.fragment_insertion_roots(fragment).unwrap();
        assert!(!other_capture.is_current(&host, fragment));
        assert!(
            host.append_fragment_effects(target, second, &captured)
                .did_change()
        );
        assert_eq!(host.first_child(target), Some(replacement));
        assert_eq!(host.first_child(fragment), Some(old));

        let captured = host.fragment_insertion_roots(fragment).unwrap();
        let previous = host.dom_version();
        assert!(host.remove_child_without_mutation_effects(fragment, old));
        assert!(host.append_child_without_mutation_effects(fragment, late));
        assert_eq!(host.dom_version(), previous);
        assert!(!captured.is_current(&host, fragment));
        assert_eq!(captured.roots(), &[old]);
        let effects = host.append_fragment_effects(target, fragment, &captured);
        assert!(effects.did_change());
        assert_eq!(
            host.child_handles(target).collect::<Vec<_>>(),
            [replacement, late]
        );
        assert_eq!(host.owner_document_handle(late), Some(other));
        assert_eq!(
            host.owner_document_handle(old),
            Some(host.document_handle())
        );
        assert!(host.dom().parent_node(old).is_none());
        assert!(host.first_child(fragment).is_none());
    }

    #[test]
    fn current_parser_capture_rejects_document_text_before_the_first_edge_write() {
        use crate::native::ParserFragment;
        let mut host = test_host();
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        assert!(ParserFragment::build(
            &mut host,
            fragment,
            document,
            |parser| {
                parser.start("div", &[]);
                parser.end();
                parser.text("forbidden");
            }
        ));
        let captured = host.fragment_insertion_roots(fragment).unwrap();
        assert!(host.dom().parsed_fragment_children(fragment).is_some());
        let original = host.child_handles(document).collect::<Vec<_>>();
        let effects = host.append_fragment_effects(document, fragment, &captured);
        assert!(!effects.did_change());
        assert!(captured.is_current(&host, fragment));
        assert_eq!(host.child_handles(document).collect::<Vec<_>>(), original);
        assert_eq!(
            host.child_handles(fragment).collect::<Vec<_>>(),
            captured.roots()
        );
        assert!(effects.style().child_list_mutations().is_empty());
        assert!(effects.observer_records().records().is_empty());
    }
}
