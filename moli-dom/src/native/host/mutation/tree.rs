use super::*;
use crate::native::{DomWriteStamp, FragmentInsertionRoots};

impl DomHost {
    pub fn append_child(&mut self, parent: DomHandle, child: DomHandle) -> bool {
        self.append_child_effects(parent, child).did_change()
    }

    /// Raw tree splice for internal clone/import construction before the
    /// constructed subtree is exposed through a Web mutation surface.
    pub fn append_child_without_mutation_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        self.insert_before_without_mutation_effects(parent, child, None)
    }

    /// Raw tree splice for parser/clone staging trees that are not yet exposed
    /// through a Web mutation surface.
    pub fn insert_before_without_mutation_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> bool {
        let previous_shadow_root = self.containing_shadow_root(child);
        let inserted = self.dom.insert_before(parent, child, reference_child);
        if inserted {
            if let Some(shadow_root) = previous_shadow_root {
                self.invalidate_shadow_slot_name_index(shadow_root);
            }
            self.invalidate_shadow_slot_name_index_for_tree_parent(parent);
            // Internal clone/import construction is intentionally silent to
            // mutation observers, but any query index that was already
            // materialized must still remain a complete view of the host.
            // The subtree is not web-observable until its owner exposes it, so
            // this does not advance query_version or emit mutation effects.
            self.record_named_index_candidates_in_subtree(child);
        }
        inserted
    }

    /// Raw removal counterpart to [`Self::insert_before_without_mutation_effects`].
    pub fn remove_child_without_mutation_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        let previous_shadow_root = self.containing_shadow_root(child);
        let removed = self.dom.remove_child(parent, child);
        if removed {
            if let Some(shadow_root) = previous_shadow_root {
                self.invalidate_shadow_slot_name_index(shadow_root);
            }
            self.invalidate_shadow_slot_name_index_for_tree_parent(parent);
        }
        removed
    }

    pub fn remove_child(&mut self, parent: DomHandle, child: DomHandle) -> bool {
        self.remove_child_effects(parent, child).did_change()
    }

    pub fn append_child_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.insert_before_effects(parent, child, None)
    }

    pub fn fragment_insertion_roots(
        &mut self,
        fragment: DomHandle,
    ) -> Option<FragmentInsertionRoots> {
        if !self.node(fragment).is_some_and(Node::is_document_fragment) {
            return None;
        }
        let roots = self.child_handles(fragment).collect();
        Some(FragmentInsertionRoots {
            stamp: DomWriteStamp::capture(&mut self.dom),
            fragment,
            roots,
        })
    }

    /// Reuse a live fragment capture only if no intervening write occurred.
    /// Structural effects and validation are unchanged on both paths.
    pub fn append_fragment_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        captured: &FragmentInsertionRoots,
    ) -> DomMutationEffects {
        crate::native::oilpan::edit(self.dom.edit_owner(), || {
            self.apply_insert_before_effects(parent, child, None, false, Some(captured))
        })
    }

    pub fn remove_child_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.remove_child_effects_with_state_preservation(parent, child, false)
    }

    pub fn remove_child_preserving_state_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.remove_child_effects_with_state_preservation(parent, child, true)
    }

    fn remove_child_effects_with_state_preservation(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        is_atomic_move: bool,
    ) -> DomMutationEffects {
        crate::native::oilpan::edit(self.dom.edit_owner(), || {
            if self.parent_node(child) != Some(parent) {
                return DomMutationEffects::default();
            }
            self.apply_remove_effects(parent, &[child], is_atomic_move)
        })
    }

    /// Remove one complete light-tree child list as a single mutation. A
    /// stale capture or a tree needing per-child slot or tool-form updates
    /// leaves the DOM untouched so the caller can use ordinary removal.
    pub fn try_remove_all_children_effects(
        &mut self,
        parent: DomHandle,
        children: &[DomHandle],
    ) -> Option<DomMutationEffects> {
        if children.len() < 2 || self.has_shadow_roots() || !self.declarative_tool_forms.is_empty()
        {
            return None;
        }
        crate::native::oilpan::edit(self.dom.edit_owner(), || {
            self.child_handles(parent)
                .eq(children.iter().copied())
                .then(|| self.apply_remove_effects(parent, children, false))
        })
    }

    fn apply_remove_effects(
        &mut self,
        parent: DomHandle,
        children: &[DomHandle],
        is_atomic_move: bool,
    ) -> DomMutationEffects {
        let child = children[0];
        let owner_document = self.owner_document_handle(parent);
        let records_enabled = self.mutation_records_enabled();
        let removed_tree_was_connected = self.is_connected(child);
        let mut tool_forms = Default::default();
        self.tool_form_tree_change(parent, children, true, &mut tool_forms);
        let mut removal_context = document::SubtreeRemovalContext::default();
        // Multiple roots here mean the complete, validated child list with
        // no shadow roots. An unedited ordinary parse has no ID bindings,
        // parser form owners, open popovers or stylesheet candidates.
        let initial = if children.len() > 1 {
            self.initial_child_range(parent)
        } else {
            None
        };
        let snapshot = if initial.is_some() {
            Default::default()
        } else {
            self.tree_mutation_snapshot(children, false, Some(&mut removal_context))
        };
        let removed_shadow_slot_assignment_snapshots = self
            .slot_assignment_snapshots_for_removed_shadow_tree_slots(&removal_context.shadow_slots);
        // Only compute the prior slot name when the parent actually has a
        // shadow root attached; otherwise no host-child slot snapshot is
        // needed (the case for every mutation on a plain non-shadow parent).
        let prior_slot_name = if self.shadow_root_handle(parent).is_some() {
            self.node(child).map(|_| self.slot_name_for_node(child))
        } else {
            None
        };
        let slot_assignment_snapshots = prior_slot_name
            .as_deref()
            .map(|slot_name| {
                self.slot_assignment_snapshots_for_host_child_names(parent, child, &[slot_name])
            })
            .unwrap_or_default();
        let previous_sibling = self.previous_sibling(child);
        let next_sibling = self.next_sibling(*children.last().unwrap());
        let focus_before_remove = self.focus_before_tree_change(parent, children);
        let candidate_changes = if let Some(range) = initial {
            self.dom.unlink_all_children(parent, children);
            // Preserve ordinary scope writes, Oilpan pins and snapshot
            // invalidation without walking the child links a second time.
            for index in range {
                let node = self
                    .dom
                    .node_mut(DomHandle::new(index))
                    .expect("initial child");
                debug_assert!(node.is_connected() && node.owner_document() == owner_document);
                node.set_tree_scope(owner_document, false, false);
            }
            Default::default()
        } else {
            self.dom
                .remove_linked_children_with_stylesheet_candidate_changes(
                    parent,
                    children,
                    is_atomic_move,
                )
        };
        self.invalidate_shadow_slot_name_index_for_tree_parent(parent);
        self.prune_disconnected_hovered_elements();
        self.reset_parser_form_owners_after_subtree_removal(&snapshot);
        self.forget_removed_tool_forms(&tool_forms);
        let mut effects = DomMutationEffects::changed();
        effects.tool_forms = tool_forms;
        effects.extend_stylesheet_candidate_changes(candidate_changes);
        self.clear_popover_open_states(
            owner_document,
            &removal_context.open_popovers,
            &mut effects,
        );
        if !is_atomic_move {
            effects.extend_stylesheet_owner_changes(
                self.sync_shadow_tree_scopes_for_removed_subtree(
                    &removal_context.shadow_hosts,
                    removed_tree_was_connected,
                ),
            );
        }
        if snapshot.may_have_id_bindings {
            self.record_svg_id_subtree_change(parent, children);
        }
        self.record_mutation(MutationScope::QueryState, [parent]);
        if let Some(document) = owner_document
            && (removed_tree_was_connected || document != self.document_handle())
        {
            self.update_document_target_from_url(document);
        }
        for &root in children {
            effects.mark_disconnected_root(root);
        }
        if records_enabled {
            effects.mark_child_list_mutation(parent, &[], children, previous_sibling, next_sibling);
        } else {
            effects.mark_style_child_list_mutation(
                parent,
                &[],
                children,
                previous_sibling,
                next_sibling,
            );
        }
        self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
        self.record_host_child_slot_changes_from_snapshots(&mut effects, slot_assignment_snapshots);
        self.record_slot_assignment_changes_from_snapshots(
            &mut effects,
            removed_shadow_slot_assignment_snapshots,
        );
        self.record_slot_changes_for_removed_shadow_tree_slots(
            &mut effects,
            &removal_context.shadow_slots,
        );
        self.finish_focus_tree_change(focus_before_remove, is_atomic_move, &mut effects);
        effects
    }

    pub fn replace_child_with_self_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        if self.node(child).and_then(Node::parent_node) != Some(parent) {
            return DomMutationEffects::default();
        }
        if !self.mutation_records_enabled() {
            return DomMutationEffects::default();
        }
        let previous_sibling = self.node(child).and_then(Node::prev_sibling);
        let next_sibling = self.node(child).and_then(Node::next_sibling);
        let mut effects = DomMutationEffects::default();
        effects.mark_child_list_mutation(
            parent,
            &[],
            std::slice::from_ref(&child),
            previous_sibling,
            next_sibling,
        );
        effects.mark_child_list_mutation(
            parent,
            std::slice::from_ref(&child),
            &[],
            previous_sibling,
            next_sibling,
        );
        effects
    }

    fn clear_popover_open_states(
        &mut self,
        owner_document: Option<DomHandle>,
        open_popovers: &[DomHandle],
        effects: &mut DomMutationEffects,
    ) {
        let mut did_change = false;
        for &handle in open_popovers {
            let Some(element) = self
                .node_mut(handle)
                .and_then(|node| node.data_mut().as_element_mut())
            else {
                continue;
            };
            if element.set_popover_open(false) {
                self.dom.update_top_layer(owner_document, handle, false);
                did_change = true;
                effects.mark_removed_open_popover(handle);
            }
        }
        if did_change {
            self.record_mutation(MutationScope::LocalState, open_popovers.iter().copied());
        }
    }

    fn clear_removed_shadow_modal_dialogs(&mut self, shadow_hosts: &[DomHandle]) {
        let mut stack = shadow_hosts
            .iter()
            .filter_map(|host| self.shadow_root_handle(*host))
            .collect::<Vec<_>>();
        while let Some(handle) = stack.pop() {
            self.dom.set_dialog_modal(handle, false);
            stack.extend(self.child_handles(handle));
            if let Some(root) = self.shadow_root_handle(handle) {
                stack.push(root);
            }
        }
    }

    pub fn insert_before(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> bool {
        self.insert_before_effects(parent, child, reference_child)
            .did_change()
    }

    pub fn insert_before_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> DomMutationEffects {
        self.insert_before_effects_with_state_preservation(parent, child, reference_child, false)
    }

    pub fn insert_before_preserving_state_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> DomMutationEffects {
        self.insert_before_effects_with_state_preservation(parent, child, reference_child, true)
    }

    fn insert_before_effects_with_state_preservation(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
        is_atomic_move: bool,
    ) -> DomMutationEffects {
        crate::native::oilpan::edit(self.dom.edit_owner(), || {
            self.apply_insert_before_effects(parent, child, reference_child, is_atomic_move, None)
        })
    }

    fn apply_insert_before_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
        is_atomic_move: bool,
        captured: Option<&FragmentInsertionRoots>,
    ) -> DomMutationEffects {
        let reference_child = if reference_child == Some(child) {
            self.node(child).and_then(Node::next_sibling)
        } else {
            reference_child
        };
        let old_owner_document = self.owner_document_handle(child);
        let records_enabled = self.mutation_records_enabled();
        let node = self.node(child);
        let collected;
        let inserted_fragment_children: &[DomHandle] =
            if let Some(roots) = captured.filter(|roots| roots.is_current(self, child)) {
                roots.roots()
            } else if node.is_some_and(Node::is_document_fragment) {
                collected = self.child_handles(child).collect::<Vec<_>>();
                &collected
            } else {
                &[]
            };
        let is_single = inserted_fragment_children.is_empty();
        let single_child_was_connected_before_insert =
            is_single && node.is_some_and(Node::is_connected);
        let old_parent = node
            .filter(|_| is_single)
            .and_then(Node::parent_node)
            .filter(|old_parent| *old_parent != parent || reference_child != Some(child));
        let inserted_roots = if is_single {
            std::slice::from_ref(&child)
        } else {
            inserted_fragment_children
        };
        let mut context = document::SubtreeRemovalContext::default();
        let fresh_children = if is_single || self.has_shadow_roots() {
            None
        } else {
            self.dom.parsed_fragment_children(child)
        };
        let snapshot = if let Some(children) = fresh_children {
            state::TreeMutationSnapshot::from_parser_fragment(children)
        } else {
            self.tree_mutation_snapshot(inserted_roots, true, old_parent.map(|_| &mut context))
        };
        let implicit_removal_slot_state = old_parent.map(|old_parent| {
            let prior_slot_name = if self.shadow_root_handle(old_parent).is_some() {
                Some(self.slot_name_for_node(child))
            } else {
                None
            };
            let slot_assignment_snapshots = prior_slot_name
                .as_deref()
                .map(|slot_name| {
                    self.slot_assignment_snapshots_for_host_child_names(
                        old_parent,
                        child,
                        &[slot_name],
                    )
                })
                .unwrap_or_default();
            let removal_context = context;
            let removed_shadow_slot_assignment_snapshots = self
                .slot_assignment_snapshots_for_removed_shadow_tree_slots(
                    &removal_context.shadow_slots,
                );
            (
                old_parent,
                slot_assignment_snapshots,
                removal_context,
                removed_shadow_slot_assignment_snapshots,
            )
        });
        let removal_record = if inserted_fragment_children.is_empty() {
            implicit_removal_slot_state
                .as_ref()
                .map(|(old_parent, ..)| {
                    let node = self.node(child).expect("child with an old parent");
                    (
                        *old_parent,
                        std::slice::from_ref(&child),
                        node.prev_sibling(),
                        node.next_sibling(),
                    )
                })
        } else {
            // The fragment loses all of its children.
            Some((child, inserted_fragment_children, None, None))
        };
        let insertion_slot_assignment_snapshots = if self.shadow_root_handle(parent).is_none() {
            Vec::new()
        } else if inserted_fragment_children.is_empty() {
            let slot_name = self.slot_name_for_node(child);
            self.slot_assignment_snapshots_for_host_child_names(parent, child, &[&slot_name])
        } else {
            let mut snapshots = Vec::new();
            for &inserted_child in inserted_fragment_children {
                let slot_name = self.slot_name_for_node(inserted_child);
                snapshots.extend(self.slot_assignment_snapshots_for_host_child_names(
                    parent,
                    inserted_child,
                    &[&slot_name],
                ));
            }
            snapshots
        };
        let had_implicit_removal = removal_record.is_some();
        let mut tool_forms = Default::default();
        if let Some((old_parent, removed, ..)) = &removal_record {
            self.tool_form_tree_change(*old_parent, removed, true, &mut tool_forms);
        }
        // All inserted roots become children of this parent in one script-free
        // splice. They share its outer tree scope, even when they host separate
        // shadow trees. containing_shadow_root includes the parent itself.
        let (roots_in_shadow_tree, inserted_shadow_slot_assignment_snapshots) =
            if let Some(shadow_root) = self.containing_shadow_root(parent) {
                (
                    inserted_roots,
                    self.slot_assignment_snapshots_for_inserted_shadow_tree_slots(
                        shadow_root,
                        inserted_roots,
                    ),
                )
            } else {
                (&[][..], Vec::new())
            };
        let previous_shadow_root = self.containing_shadow_root(child);
        let focus_before_insert = self.focus_before_tree_change(parent, inserted_roots);
        let candidate_changes = self.dom.insert_before_with_relink(
            parent,
            child,
            reference_child,
            is_atomic_move,
            snapshot.relink,
            Some(inserted_fragment_children),
        );
        if let Some(candidate_changes) = candidate_changes {
            if inserted_fragment_children.is_empty()
                && self.node(child).is_some_and(Node::is_document_fragment)
            {
                // The insertion was valid, but an empty fragment has no
                // mutation payloads or tree invalidations. Keep the success
                // flag used by appendChild/insertBefore callers.
                return DomMutationEffects::changed();
            }
            if !is_atomic_move
                && single_child_was_connected_before_insert
                && let Some((_, _, context, _)) = implicit_removal_slot_state.as_ref()
            {
                // Shadow descendants are retargeted separately from the light tree.
                // An ordinary append/insert ends their modal openings as well.
                self.clear_removed_shadow_modal_dialogs(&context.shadow_hosts);
            }
            if let Some(shadow_root) = previous_shadow_root {
                self.invalidate_shadow_slot_name_index(shadow_root);
            }
            self.invalidate_shadow_slot_name_index_for_tree_parent(parent);
            self.reset_parser_form_owners_after_subtree_insertion(
                inserted_roots,
                had_implicit_removal,
                &snapshot,
            );
            self.normalize_selected_options_after_owner_select_changes(&snapshot.options);
            self.normalize_checked_radio_groups_after_form_owner_changes(&snapshot.checked_radios);
            let new_owner_document = self.owner_document_handle(parent);
            let removed_connected_shadow_tree = single_child_was_connected_before_insert
                && implicit_removal_slot_state
                    .as_ref()
                    .is_some_and(|(_, _, context, _)| !context.shadow_hosts.is_empty())
                && (!self.is_connected(child) || new_owner_document != old_owner_document);
            let departed_connected_shadow_tree_document = if removed_connected_shadow_tree {
                old_owner_document
            } else {
                None
            };
            let mut shadow_stylesheet_owner_changes = Vec::new();
            self.forget_removed_tool_forms(&tool_forms);
            let mut effects = self.tree_insertion_effects(parent, inserted_roots);
            // ParserFragment registers materialized tag indexes on allocation
            // and named indexes when applying attributes. Indexes created later
            // also inspect detached elements. A fresh ordinary fragment has no
            // frame owners, and the revision check above excludes later edits.
            let inserted_shadow_hosts = if snapshot.check_candidates {
                self.record_inserted_subtree_candidates_in_subtrees(inserted_roots, &mut effects)
            } else {
                Vec::new()
            };
            shadow_stylesheet_owner_changes.extend(
                self.sync_shadow_tree_scopes_for_inserted_subtrees(
                    roots_in_shadow_tree,
                    &inserted_shadow_hosts,
                    departed_connected_shadow_tree_document,
                ),
            );
            let previous_parent = removal_record.as_ref().map(|(parent, ..)| *parent);
            if snapshot.may_have_id_bindings {
                self.record_svg_id_subtree_change(parent, inserted_roots);
                if let Some((old_parent, removed, ..)) = &removal_record {
                    self.record_svg_id_subtree_change(*old_parent, removed);
                }
            }
            if removal_record
                .as_ref()
                .is_some_and(|(old_parent, _, _, next)| {
                    *old_parent == parent && *next == reference_child
                })
                && self.can_reinsert_plain_child_at(parent, child, reference_child)
            {
                // A same-position insertion still performs DOM removal and
                // insertion steps. Only the structural layout input is unchanged.
                self.record_mutation_with_layout_input(
                    MutationScope::QueryState,
                    [child],
                    LayoutInputChange::Style,
                );
            } else {
                self.record_mutation(
                    MutationScope::QueryState,
                    [parent].into_iter().chain(previous_parent),
                );
                // Insertion can change inherited inputs even when the inserted
                // node's nearest principal box stays the same.
                for &root in inserted_roots {
                    self.note_tracked_layout_subtree(root);
                }
            }
            // The lifecycle connection flag only covers the host document.
            // Secondary documents (e.g. DOMParser results) also resolve URL
            // fragments. Refresh each affected document once, even on reorder.
            let removed_from = old_owner_document.filter(|&document| {
                single_child_was_connected_before_insert
                    || (old_parent.is_some() && document != self.document_handle())
            });
            if let Some(document) = removed_from {
                self.update_document_target_from_url(document);
            }
            if new_owner_document != removed_from
                && let Some(document) = new_owner_document
                && (document != self.document_handle() || self.is_connected(parent))
            {
                self.update_document_target_from_url(document);
            }
            self.tool_form_tree_change(parent, inserted_roots, false, &mut tool_forms);
            effects.tool_forms = tool_forms;
            effects.extend_stylesheet_candidate_changes(candidate_changes);
            effects.extend_stylesheet_owner_changes(shadow_stylesheet_owner_changes);
            if single_child_was_connected_before_insert && !self.is_connected(child) {
                effects.mark_disconnected_root(child);
            }
            if single_child_was_connected_before_insert
                && (!self.is_connected(child) || new_owner_document != old_owner_document)
                && let Some((_, _, removal_context, _)) = implicit_removal_slot_state.as_ref()
            {
                self.clear_popover_open_states(
                    old_owner_document,
                    &removal_context.open_popovers,
                    &mut effects,
                );
            }
            if let Some((old_parent, removed_nodes, previous_sibling, next_sibling)) =
                removal_record
            {
                if records_enabled {
                    effects.mark_child_list_mutation(
                        old_parent,
                        &[],
                        removed_nodes,
                        previous_sibling,
                        next_sibling,
                    );
                } else {
                    effects.mark_style_child_list_mutation(
                        old_parent,
                        &[],
                        removed_nodes,
                        previous_sibling,
                        next_sibling,
                    );
                }
                self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, old_parent);
            }
            if let Some((
                old_parent,
                slot_assignment_snapshots,
                removal_context,
                removed_shadow_slot_assignment_snapshots,
            )) = implicit_removal_slot_state
            {
                self.record_host_child_slot_changes_from_snapshots(
                    &mut effects,
                    slot_assignment_snapshots,
                );
                self.record_slot_assignment_changes_from_snapshots(
                    &mut effects,
                    removed_shadow_slot_assignment_snapshots,
                );
                self.record_slot_fallback_child_change(&mut effects, old_parent);
                self.record_slot_changes_for_removed_shadow_tree_slots(
                    &mut effects,
                    &removal_context.shadow_slots,
                );
            }
            if inserted_fragment_children.is_empty() {
                let previous_sibling = self.previous_sibling(child);
                let next_sibling = self.next_sibling(child);
                if records_enabled {
                    effects.mark_child_list_mutation(
                        parent,
                        std::slice::from_ref(&child),
                        &[],
                        previous_sibling,
                        next_sibling,
                    );
                } else {
                    effects.mark_style_child_list_mutation(
                        parent,
                        std::slice::from_ref(&child),
                        &[],
                        previous_sibling,
                        next_sibling,
                    );
                }
            } else {
                let previous_sibling = inserted_fragment_children
                    .first()
                    .and_then(|handle| self.node(*handle).and_then(Node::prev_sibling));
                let next_sibling = inserted_fragment_children
                    .last()
                    .and_then(|handle| self.node(*handle).and_then(Node::next_sibling));
                if records_enabled {
                    effects.mark_child_list_mutation(
                        parent,
                        inserted_fragment_children,
                        &[],
                        previous_sibling,
                        next_sibling,
                    );
                } else {
                    effects.mark_style_child_list_mutation(
                        parent,
                        inserted_fragment_children,
                        &[],
                        previous_sibling,
                        next_sibling,
                    );
                }
            }
            self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
            self.record_host_child_slot_changes_from_snapshots(
                &mut effects,
                insertion_slot_assignment_snapshots,
            );
            self.record_slot_assignment_changes_from_snapshots(
                &mut effects,
                inserted_shadow_slot_assignment_snapshots,
            );
            self.record_slot_fallback_child_change(&mut effects, parent);
            self.record_slot_changes_for_inserted_shadow_tree_slots_in_subtrees(
                &mut effects,
                roots_in_shadow_tree,
            );
            self.finish_focus_tree_change(focus_before_insert, is_atomic_move, &mut effects);
            // No callbacks can run between taking the snapshot and committing
            // the insertion. Later effects may reenter script before CSP runs.
            if snapshot.style_free {
                effects.mark_style_free_insertion(&mut self.dom);
            }
            return effects;
        }
        DomMutationEffects::default()
    }

    fn normalize_selected_options_after_owner_select_changes(
        &mut self,
        snapshots: &[(DomHandle, Option<DomHandle>, bool)],
    ) {
        for &(option, previous_select, was_selected) in snapshots {
            let Some(select) = self.option_nearest_ancestor_select(option) else {
                continue;
            };
            if previous_select == Some(select)
                || !was_selected
                || self
                    .node(select)
                    .and_then(Node::as_element)
                    .is_some_and(|element| element.has_attribute("multiple"))
            {
                continue;
            }
            for peer in self.select_option_elements(select) {
                self.set_option_selectedness_preserving_dirty(peer, peer == option);
            }
            let _ = self.set_select_explicit_none_state(select, false);
        }
    }

    pub fn text_content(&self, handle: DomHandle) -> Option<String> {
        self.dom.text_content(handle)
    }

    pub fn inner_html(&self, handle: DomHandle) -> Option<String> {
        self.dom.inner_html(handle)
    }

    pub fn node_metadata(&self, handle: DomHandle) -> Option<LiveDomNodeMetadata> {
        self.dom.node_metadata(handle)
    }

    pub fn set_text_content(&mut self, handle: DomHandle, value: &str) -> bool {
        self.set_text_content_effects(handle, value).did_change()
    }

    /// Appends parser character tokens while retaining the text node's capacity.
    /// Old text is copied only when mutation records need its previous value.
    pub fn append_text_to_text_node_effects(
        &mut self,
        handle: DomHandle,
        value: &str,
    ) -> DomMutationEffects {
        if value.is_empty() {
            return DomMutationEffects::default();
        }
        let records_enabled = self.mutation_records_enabled();
        let Some(text) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_text_mut())
        else {
            return DomMutationEffects::default();
        };
        let old_value = records_enabled.then(|| text.data().to_owned());
        text.append_data(value);
        self.character_data_effects(handle, true, true, old_value)
    }

    fn character_data_effects(
        &mut self,
        handle: DomHandle,
        changed: bool,
        is_text: bool,
        old_value: Option<String>,
    ) -> DomMutationEffects {
        let mut effects = if changed {
            self.record_mutation(MutationScope::QueryState, [handle]);
            let mut effects = self.node_update_effects(handle);
            if is_text {
                effects.mark_style_character_data_mutation(handle);
                self.tool_form_text_change(handle, &mut effects.tool_forms);
            }
            effects
        } else {
            DomMutationEffects::default()
        };
        // Replace data runs the parent's children changed steps even for
        // equal data and for comments or processing instructions.
        if let Some(parent) = self.parent_node(handle) {
            self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
        }
        if self.mutation_records_enabled() {
            effects.mark_character_data_mutation(handle, old_value);
        }
        effects
    }

    pub fn set_text_content_effects(
        &mut self,
        handle: DomHandle,
        value: &str,
    ) -> DomMutationEffects {
        let Some(node_type) = self.node(handle).map(Node::node_type) else {
            return DomMutationEffects::default();
        };

        match node_type {
            NodeType::Text | NodeType::CDataSection => {
                let records_enabled = self.mutation_records_enabled();
                let old_value = if records_enabled {
                    self.node(handle)
                        .and_then(Node::node_value)
                        .map(str::to_owned)
                } else {
                    None
                };
                let changed = match node_type {
                    NodeType::Text => {
                        let Some(text) = self
                            .node_mut(handle)
                            .and_then(|node| node.data_mut().as_text_mut())
                        else {
                            return DomMutationEffects::default();
                        };
                        if text.data() == value {
                            false
                        } else {
                            text.set_data(value.to_owned());
                            true
                        }
                    }
                    NodeType::CDataSection => {
                        let Some(cdata) = self
                            .node_mut(handle)
                            .and_then(|node| node.data_mut().as_cdata_section_mut())
                        else {
                            return DomMutationEffects::default();
                        };
                        if cdata.data() == value {
                            false
                        } else {
                            cdata.set_data(value.to_owned());
                            true
                        }
                    }
                    _ => false,
                };
                self.character_data_effects(handle, changed, true, old_value)
            }
            NodeType::Element | NodeType::DocumentFragment => {
                let children = self.child_handles(handle).collect::<Vec<_>>();
                let records_enabled = self.mutation_records_enabled();
                let added_text = if value.is_empty() {
                    None
                } else {
                    let owner_document = match self.owner_document_handle(handle) {
                        Some(owner_document) => owner_document,
                        None => return DomMutationEffects::default(),
                    };
                    Some(self.create_text_node_for_document(owner_document, value))
                };
                let mut effects = DomMutationEffects::default();
                for &child in &children {
                    effects.merge(self.remove_child_effects(handle, child));
                }

                if let Some(text_handle) = added_text {
                    let insertion = self.append_child_effects(handle, text_handle);
                    // With no removals, append already produced exactly the
                    // child-list record required by replace-all.
                    if children.is_empty() {
                        return insertion;
                    }
                    effects.merge(insertion);
                }
                if records_enabled && effects.did_change() {
                    effects.clear_mutation_records();
                    effects.mark_child_list_mutation(
                        handle,
                        added_text.as_slice(),
                        &children,
                        None,
                        None,
                    );
                }
                effects
            }
            NodeType::Document => DomMutationEffects::default(),
            NodeType::Comment => {
                let records_enabled = self.mutation_records_enabled();
                let old_value = if records_enabled {
                    self.node(handle)
                        .and_then(Node::node_value)
                        .map(str::to_owned)
                } else {
                    None
                };
                let Some(comment) = self
                    .node_mut(handle)
                    .and_then(|node| node.data_mut().as_comment_mut())
                else {
                    return DomMutationEffects::default();
                };
                let changed = comment.data() != value;
                if changed {
                    comment.set_data(value.to_owned());
                }
                self.character_data_effects(handle, changed, false, old_value)
            }
            NodeType::ProcessingInstruction => {
                let records_enabled = self.mutation_records_enabled();
                let old_value = if records_enabled {
                    self.node(handle)
                        .and_then(Node::node_value)
                        .map(str::to_owned)
                } else {
                    None
                };
                let Some(pi) = self
                    .node_mut(handle)
                    .and_then(|node| node.data_mut().as_processing_instruction_mut())
                else {
                    return DomMutationEffects::default();
                };
                let changed = pi.data() != value;
                if changed {
                    pi.set_data(value.to_owned());
                }
                self.character_data_effects(handle, changed, false, old_value)
            }
            NodeType::DocumentType => DomMutationEffects::default(),
        }
    }

    pub fn normalize_effects(&mut self, handle: DomHandle) -> DomMutationEffects {
        if self.node(handle).is_none() {
            return DomMutationEffects::default();
        }

        let mut containers = Vec::new();
        let mut stack = vec![handle];
        while let Some(container) = stack.pop() {
            let Some(node) = self.node(container) else {
                continue;
            };
            if !node.can_have_children() {
                continue;
            }
            containers.push(container);
            stack.extend(
                self.child_handles_reversed(container)
                    .filter(|child| self.node(*child).is_some_and(Node::can_have_children)),
            );
        }

        let mut effects = DomMutationEffects::default();
        for container in containers.into_iter().rev() {
            effects.merge(self.normalize_direct_child_text_effects(container));
        }
        effects
    }

    fn normalize_direct_child_text_effects(&mut self, handle: DomHandle) -> DomMutationEffects {
        let mut effects = DomMutationEffects::default();
        let mut child = self.node(handle).and_then(Node::first_child);
        while let Some(child_handle) = child {
            let next = self.node(child_handle).and_then(Node::next_sibling);
            let Some(child_type) = self.node(child_handle).map(Node::node_type) else {
                child = next;
                continue;
            };

            if child_type == NodeType::Text {
                let current = self
                    .node(child_handle)
                    .and_then(Node::node_value)
                    .unwrap_or_default()
                    .to_owned();
                if current.is_empty() {
                    effects.merge(self.remove_child_effects(handle, child_handle));
                    child = next;
                    continue;
                }

                let mut merged = current.clone();
                let mut adjacent = next;
                while let Some(sibling_handle) = adjacent {
                    let is_text = self
                        .node(sibling_handle)
                        .is_some_and(|node| node.node_type() == NodeType::Text);
                    if !is_text {
                        break;
                    }
                    let sibling_data = self
                        .node(sibling_handle)
                        .and_then(Node::node_value)
                        .unwrap_or_default()
                        .to_owned();
                    if !sibling_data.is_empty() {
                        merged.push_str(&sibling_data);
                        effects.merge(self.set_text_content_effects(child_handle, &merged));
                    }
                    effects.merge(self.remove_child_effects(handle, sibling_handle));
                    adjacent = self.node(child_handle).and_then(Node::next_sibling);
                }
                child = adjacent;
                continue;
            }

            child = next;
        }

        effects
    }

    pub fn connected_script_handles(&self, root: DomHandle) -> Vec<DomHandle> {
        self.connected_scripts_in_subtrees(std::slice::from_ref(&root))
            .collect()
    }

    pub fn connected_scripts_in_subtrees<'a>(
        &'a self,
        roots: &'a [DomHandle],
    ) -> impl Iterator<Item = DomHandle> + 'a {
        self.connected_subtrees(roots)
            .filter(|node| {
                node.data()
                    .as_element()
                    .is_some_and(|element| element.is_script_element())
                    && node.value().is_connected()
            })
            .map(|node| node.id())
    }

    pub fn script_handles_in_subtree(&self, root: DomHandle) -> Vec<DomHandle> {
        self.shadow_including_subtree_refs(root)
            .filter(|node| {
                node.data()
                    .as_element()
                    .is_some_and(|element| element.is_script_element())
            })
            .map(|node| node.id())
            .collect()
    }

    pub fn snapshot_document(&self) -> NativeDom {
        self.dom.clone()
    }

    fn tree_insertion_effects(
        &self,
        parent: DomHandle,
        inserted_roots: &[DomHandle],
    ) -> DomMutationEffects {
        let mut effects = DomMutationEffects::changed();
        for root in self.dom.root_refs(inserted_roots) {
            effects.mark_connected_root(root.id());
            if root.value().is_script_element() {
                effects.mark_script_prepare_trigger(root.id(), ScriptPrepareTriggerKind::Connected);
            } else if root.value().is_connected()
                && (root.first_child().is_some()
                    || self
                        .shadow_root_handle(root.id())
                        .is_some_and(|shadow| self.dom.first_child(shadow).is_some()))
            {
                effects.mark_connected_script_root(root.id());
            }
        }
        if self.is_script_element(parent) {
            effects.mark_script_prepare_trigger(parent, ScriptPrepareTriggerKind::ChildInsertion);
        }
        effects
    }

    /// Check whether a single child is an ordinary container already at the
    /// insertion point. Controls, resources, custom elements and shadow hosts
    /// can have observable removal steps even when their position is stable.
    pub fn can_reinsert_plain_child_at(
        &self,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> bool {
        if !self.node(child).is_some_and(|node| {
            node.parent_node() == Some(parent)
                && node.next_sibling() == reference_child
                && node.is_element()
        }) || self.shadow_root_handle(parent).is_some()
        {
            return false;
        }
        self.dom.light_subtree_refs(child, true).all(|node| {
            node.is_text()
                || node.data().as_element().is_some_and(|element| {
                    (element.is_html_element("div") || element.is_html_element("span"))
                        && element.custom_element_is_name().is_none()
                        && !element.popover_open()
                        && self.shadow_root_handle(node.id()).is_none()
                })
        })
    }

    pub(super) fn node_update_effects(&self, _handle: DomHandle) -> DomMutationEffects {
        DomMutationEffects::changed()
    }

    fn mark_stylesheet_owner_contents_change_for_parent(
        &self,
        effects: &mut DomMutationEffects,
        parent: DomHandle,
    ) {
        if self.is_inline_style_sheet_owner(parent)
            && !self.is_style_element_parsing_children(parent)
        {
            effects.mark_stylesheet_owner_contents_change(
                parent,
                self.dom.stylesheet_candidate_tree_scope_for_node(parent),
            );
        }
    }
}
