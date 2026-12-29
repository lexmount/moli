use crate::native::host::StylesheetCandidateChanges;
use crate::native::{NativeDom, NativeNodeId, Node};

#[derive(Clone, Copy)]
enum StylesheetCandidateRegistryMutation {
    None,
    Register,
    Unregister { parent: NativeNodeId },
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
    collect_stylesheet_owners: bool,
    detect_base_state_owner: bool,
    // Internal detach/insert phases of a validated moveBefore() operation.
    is_atomic_move: bool,
    changes: OwnerLifecycleChanges,
}

impl OwnerLifecycleTraversal {
    fn new(
        registry_mutation: StylesheetCandidateRegistryMutation,
        collect_stylesheet_owners: bool,
        detect_base_state_owner: bool,
    ) -> Self {
        Self {
            registry_mutation,
            collect_stylesheet_owners,
            detect_base_state_owner,
            is_atomic_move: false,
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
            || self.is_host_including_inclusive_ancestor(child, parent)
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
                !self.is_host_including_inclusive_ancestor(*fragment_child, parent)
                    && self.node(*fragment_child).is_some_and(|node| {
                        !node.data().is_document_fragment()
                            && Self::can_insert_child_type(parent_type, node.node_type())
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
            if commit_candidate_registration {
                self.register_stylesheet_candidates(changes.stylesheet_candidates.registered());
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
        if parent_connected
            && let Some(from) = self.parent_node(child)
            && let Some(document) = owner_document
            && self.can_relink_in_document(child, document)
        {
            // Resolve the insertion gap *after* closing the old one. This
            // also covers re-insertion immediately before the next sibling.
            self.unlink_from_neighbors(from, child);
            self.link_child_before(parent, child, reference_child);
            return OwnerLifecycleChanges::default();
        }

        let mut changes =
            self.detach_from_parent_with_owner_lifecycle_changes(child, is_atomic_move);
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

    // Only skip the two lifecycle walks when all light descendants already
    // have their final state and none has removal or insertion work. The
    // host still publishes both mutations, including for a same-parent move.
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
        let previous = match reference_child {
            Some(reference_child) => self.previous_sibling(reference_child),
            None => self.last_child(parent),
        };
        {
            let child_node = self.node_mut(child).expect("child must exist");
            child_node.adopt_into(parent, previous, reference_child);
        }

        match previous {
            Some(previous) => {
                self.node_mut(previous)
                    .expect("previous sibling must exist")
                    .set_next_sibling(Some(child));
            }
            None => {
                self.node_mut(parent)
                    .expect("parent must exist")
                    .set_first_child(Some(child));
            }
        }

        match reference_child {
            Some(reference_child) => {
                self.node_mut(reference_child)
                    .expect("reference child must exist")
                    .set_prev_sibling(Some(child));
            }
            None => {
                self.node_mut(parent)
                    .expect("parent must exist")
                    .set_last_child(Some(child));
            }
        }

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

    // The caller either clears the child's links or overwrites all three
    // during relinking. No script or callbacks run between these operations.
    fn unlink_from_neighbors(&mut self, parent: NativeNodeId, child: NativeNodeId) {
        let node = self.node(child).expect("child must exist");
        let previous = node.prev_sibling();
        let next = node.next_sibling();

        if let Some(previous) = previous {
            self.node_mut(previous)
                .expect("previous sibling must exist")
                .set_next_sibling(next);
        } else {
            self.node_mut(parent)
                .expect("parent must exist")
                .set_first_child(next);
        }

        if let Some(next) = next {
            self.node_mut(next)
                .expect("next sibling must exist")
                .set_prev_sibling(previous);
        } else {
            self.node_mut(parent)
                .expect("parent must exist")
                .set_last_child(previous);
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
        Some(self.detach_from_parent_with_stylesheet_candidate_changes(child))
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
            self.detach_from_parent_with_owner_lifecycle_changes(child, true)
                .stylesheet_candidates,
        )
    }

    pub(crate) fn detach_from_parent_with_stylesheet_candidate_changes(
        &mut self,
        child: NativeNodeId,
    ) -> StylesheetCandidateChanges {
        self.detach_from_parent_with_owner_lifecycle_changes(child, false)
            .stylesheet_candidates
    }

    fn detach_from_parent_with_owner_lifecycle_changes(
        &mut self,
        child: NativeNodeId,
        is_atomic_move: bool,
    ) -> OwnerLifecycleChanges {
        let Some(parent) = self.parent_node(child) else {
            return OwnerLifecycleChanges::default();
        };
        let owner_document = self.node(child).and_then(Node::owner_document);
        self.unlink_from_neighbors(parent, child);
        self.node_mut(child)
            .expect("child must exist")
            .clear_tree_links();
        let mut traversal = OwnerLifecycleTraversal::new(
            StylesheetCandidateRegistryMutation::Unregister { parent },
            false,
            true,
        );
        traversal.is_atomic_move = is_atomic_move;
        self.retarget_owner_lifecycle_subtrees(
            &[child],
            owner_document,
            false,
            false,
            &mut traversal,
        );
        let mut changes = traversal.changes;
        self.unregister_stylesheet_candidates(changes.stylesheet_candidates.unregistered());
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
        let mut traversal =
            OwnerLifecycleTraversal::new(StylesheetCandidateRegistryMutation::None, true, false);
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
        let mut traversal =
            OwnerLifecycleTraversal::new(StylesheetCandidateRegistryMutation::None, false, false);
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
        if commit_registration {
            self.register_stylesheet_candidates(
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
        // Only candidates need a scope. All roots share a destination,
        // and the old parent stays in the source scope after unlinking.
        let scope = std::cell::OnceCell::new();
        // Drain each subtree before taking the next fragment root.
        let mut remaining_roots = roots
            .iter()
            .map(|&root| (root, owner_document, connected, in_document_tree, true));
        // An element with text or any single-child chain needs no heap stack.
        let mut next = None;
        let mut stack = Vec::new();
        while let Some((handle, owner_document, connected, in_document_tree, track_candidates)) =
            next.take()
                .or_else(|| stack.pop())
                .or_else(|| remaining_roots.next())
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
                let scope_for = |anchor| {
                    *scope.get_or_init(|| self.stylesheet_candidate_tree_scope_for_node(anchor))
                };
                match registry_mutation {
                    StylesheetCandidateRegistryMutation::None => {}
                    StylesheetCandidateRegistryMutation::Register => {
                        if let Some(tree_scope) = scope_for(roots[0]) {
                            traversal
                                .changes
                                .stylesheet_candidates
                                .record_registered(handle, tree_scope);
                        }
                    }
                    StylesheetCandidateRegistryMutation::Unregister { parent } => {
                        if let Some(tree_scope) = scope_for(parent) {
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
            // Save IDs only. A mutable borrow below may detach a COW chunk.
            let mut child = current.last_child();
            if close_modal {
                // Remove the modal opening from the old document before adoption.
                self.set_dialog_modal(handle, false);
            }
            if changes_state {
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
            if deliver_meta {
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
