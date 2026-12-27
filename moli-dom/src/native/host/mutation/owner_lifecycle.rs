use crate::native::host::StylesheetCandidateChanges;
use crate::native::oilpan::Splice;
use crate::native::{NativeDom, NativeNodeId, Node};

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
        self.insert_before_with_stylesheet_candidate_changes_and_registration(
            parent,
            child,
            reference_child,
            true,
            false,
        )
        .map(|changes| changes.stylesheet_candidates)
    }

    pub(crate) fn insert_before_preserving_state_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    ) -> Option<StylesheetCandidateChanges> {
        self.insert_before_with_stylesheet_candidate_changes_and_registration(
            parent,
            child,
            reference_child,
            true,
            true,
        )
        .map(|changes| changes.stylesheet_candidates)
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
        let first = roots[0];
        let last = *roots.last().expect("nonempty fragment");
        let previous = match reference {
            Some(next) => self.previous_sibling(next),
            None => self.last_child(parent),
        };

        let source = self.node_mut(fragment).expect("validated fragment");
        source.set_first_child(None);
        source.set_last_child(None);
        for &root in roots {
            let node = self.node_mut(root).expect("validated fragment child");
            let prev = if root == first {
                previous
            } else {
                node.prev_sibling()
            };
            let next = if root == last {
                reference
            } else {
                node.next_sibling()
            };
            node.adopt_into(parent, prev, next);
        }
        if let Some(prev) = previous {
            self.node_mut(prev).unwrap().set_next_sibling(Some(first));
        } else {
            self.node_mut(parent).unwrap().set_first_child(Some(first));
        }
        if let Some(next) = reference {
            self.node_mut(next).unwrap().set_prev_sibling(Some(last));
        } else {
            self.node_mut(parent).unwrap().set_last_child(Some(last));
        }

        let target = self.node(parent).expect("validated insertion parent");
        let owner = if target.is_document() {
            Some(parent)
        } else {
            target.owner_document()
        };
        let connected = target.is_connected();
        self.retarget_subtrees_and_register_stylesheet_candidates(
            roots, owner, connected, connected, false, true,
        )
    }

    fn insert_before_with_stylesheet_candidate_changes_and_registration(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        mut reference_child: Option<NativeNodeId>,
        commit_candidate_registration: bool,
        is_atomic_move: bool,
    ) -> Option<OwnerLifecycleChanges> {
        let parent_type = self.node(parent)?.node_type();
        let child_node = self.node(child)?;
        if !Self::can_insert_child_type(parent_type, child_node.node_type())
            || self.host_including_ancestor_from(child_node, parent)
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
                reference_child = self.next_sibling(child);
            }
        }
        if let Some(fragment) = child_node.data().as_document_fragment() {
            let fragment_children = self.child_ids(child).collect::<Vec<_>>();
            let all_children_are_insertable = fragment_children.iter().all(|fragment_child| {
                self.node(*fragment_child).is_some_and(|node| {
                    !node.data().is_document_fragment()
                        && Self::can_insert_child_type(parent_type, node.node_type())
                        && !self.host_including_ancestor_from(node, parent)
                })
            });
            if !all_children_are_insertable {
                return None;
            }

            let changes = if !fragment_children.is_empty()
                && !is_atomic_move
                && fragment.host().is_none()
                && !child_node.is_connected()
                && self
                    .stylesheet_candidate_tree_scope_for_node(child)
                    .is_none()
            {
                self.commit_detached_fragment(parent, child, &fragment_children, reference_child)
            } else {
                let mut changes = OwnerLifecycleChanges::default();
                for &fragment_child in &fragment_children {
                    changes.merge(self.commit_validated_non_fragment_insertion(
                        parent,
                        fragment_child,
                        reference_child,
                        false,
                        is_atomic_move,
                    ));
                }
                changes
            };
            if commit_candidate_registration
                && !changes.stylesheet_candidates.registered().is_empty()
                && let Some(tree_scope) = self.stylesheet_candidate_tree_scope_for_node(parent)
            {
                self.register_stylesheet_candidates(
                    tree_scope,
                    changes.stylesheet_candidates.registered(),
                );
            }
            if commit_candidate_registration
                && changes.contains_base_state_owner
                && let Some(document) = self.document_tree_owner(parent)
            {
                self.process_base_element(document, false);
            }
            return Some(changes);
        }

        Some(self.commit_validated_non_fragment_insertion(
            parent,
            child,
            reference_child,
            commit_candidate_registration,
            is_atomic_move,
        ))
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
            if parent_connected
                && let Some(document) = owner_document
                && self.can_relink_in_document(child, document)
            {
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
            self.detach_linked_child(
                from,
                child,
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
    fn can_relink_in_document(&self, root: NativeNodeId, document: NativeNodeId) -> bool {
        self.light_subtree_nodes(root, true).all(|node| {
            node.is_connected()
                && node.flags().in_document_tree()
                && node.owner_document() == Some(document)
                && !Self::is_stylesheet_candidate(node)
                && !Self::is_base_state_owner(node)
                && !node.is_html_element_named("meta")
                && !node.is_html_element_named("img")
                && !node
                    .as_element()
                    .is_some_and(|element| element.dialog_modal())
        })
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

    fn unlink_child(&mut self, parent: NativeNodeId, child: NativeNodeId) {
        self.splice(parent, child, Splice::Remove);
    }

    pub(crate) fn remove_child_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
    ) -> Option<StylesheetCandidateChanges> {
        if self.parent_node(child) != Some(parent) {
            return None;
        }
        Some(
            self.detach_linked_child(parent, child, false, None)
                .stylesheet_candidates,
        )
    }

    pub(crate) fn remove_child_preserving_state_with_stylesheet_candidate_changes(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
    ) -> Option<StylesheetCandidateChanges> {
        if self.parent_node(child) != Some(parent) {
            return None;
        }
        Some(
            self.detach_linked_child(parent, child, true, None)
                .stylesheet_candidates,
        )
    }

    pub(crate) fn detach_from_parent_with_stylesheet_candidate_changes(
        &mut self,
        child: NativeNodeId,
    ) -> StylesheetCandidateChanges {
        let Some(parent) = self.parent_node(child) else {
            return StylesheetCandidateChanges::default();
        };
        self.detach_linked_child(parent, child, false, None)
            .stylesheet_candidates
    }

    fn detach_linked_child(
        &mut self,
        parent: NativeNodeId,
        child: NativeNodeId,
        is_atomic_move: bool,
        reconnect_document: Option<NativeNodeId>,
    ) -> OwnerLifecycleChanges {
        let owner_document = self.node(child).and_then(Node::owner_document);
        self.unlink_child(parent, child);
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
            &[child],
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
            let current = self.node(handle).expect("node must exist");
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
            // Save IDs only. A mutable borrow below may detach a COW chunk.
            let mut child = if current.can_have_children() {
                current.last_child()
            } else {
                None
            };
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
            let mut push = |item| {
                if let Some(pending) = next.replace(item) {
                    stack.push(pending);
                }
            };
            while let Some(id) = child {
                push((
                    id,
                    owner_document,
                    connected,
                    in_document_tree,
                    track_candidates,
                ));
                child = self.previous_sibling(id);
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
