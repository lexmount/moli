use super::*;
use std::sync::Arc;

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
            self.record_query_index_candidates_in_subtree(child);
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

    pub fn remove_child_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.remove_child_effects_with_state_preservation(parent, child, false, false)
    }

    pub fn remove_child_effects_for_reinsertion(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.remove_child_effects_with_state_preservation(parent, child, false, true)
    }

    pub fn remove_child_preserving_state_effects(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
    ) -> DomMutationEffects {
        self.remove_child_effects_with_state_preservation(parent, child, true, true)
    }

    fn remove_child_effects_with_state_preservation(
        &mut self,
        parent: DomHandle,
        child: DomHandle,
        is_atomic_move: bool,
        preserve_blurring_focus: bool,
    ) -> DomMutationEffects {
        let owner_document = self.owner_document_handle(parent);
        let records_enabled = self.mutation_records_enabled();
        let observer_ancestors = self
            .mutation_observer_records_enabled
            .get()
            .then(|| self.observer_removal_ancestors(parent));
        let removed_tree_was_connected = self.is_connected(child);
        let parser_form_owner_resets = self.parser_form_owner_resets_for_removed_subtrees(&[child]);
        let radio_form_owners = self.checked_radio_form_owners_before_tree_change(
            parent,
            &[child],
            &parser_form_owner_resets,
        );
        let removal_context = self.subtree_removal_context(child);
        let option_owners_before_remove = self
            .ancestor_select_with_explicit_none(parent)
            .map(|_| self.option_owner_snapshots_in_subtrees(&[child]));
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
        let previous_sibling = self.node(child).and_then(Node::prev_sibling);
        let next_sibling = self.node(child).and_then(Node::next_sibling);
        let focus_before_remove =
            self.focus_before_tree_change(parent, std::slice::from_ref(&child));
        let previous_textarea_value = self.textarea_value_excluding_children(parent, &[]);
        let candidate_changes = if is_atomic_move {
            self.dom
                .remove_child_preserving_state_with_stylesheet_candidate_changes(parent, child)
        } else {
            self.dom
                .remove_child_with_stylesheet_candidate_changes(parent, child)
        };
        if let Some(candidate_changes) = candidate_changes {
            self.invalidate_shadow_slot_name_index_for_tree_parent(parent);
            self.prune_disconnected_hovered_elements();
            self.reset_parser_form_owners_after_subtree_removal(child, &parser_form_owner_resets);
            if let Some(snapshots) = option_owners_before_remove {
                self.normalize_selected_options_after_owner_select_changes(&snapshots, &[]);
            }
            let mut effects = DomMutationEffects::changed();
            self.normalize_checked_radio_groups_after_form_owner_changes(
                &radio_form_owners,
                &mut effects,
            );
            effects.record_textarea_value_change(
                parent,
                previous_textarea_value.as_ref(),
                self.textarea_value_excluding_children(parent, &[]).as_ref(),
            );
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
            self.record_svg_id_subtree_change(parent, &[child]);
            self.record_mutation(MutationScope::QueryState, [parent]);
            if let Some(document) = owner_document {
                self.update_document_target_from_url(document);
            }
            effects.mark_disconnected_root(child);
            if let Some(ancestors) = observer_ancestors {
                effects.mark_observer_subtree_removal(child, ancestors);
            }
            if records_enabled {
                effects.mark_child_list_mutation(
                    parent,
                    &[],
                    &[child],
                    previous_sibling,
                    next_sibling,
                );
            } else {
                effects.mark_style_child_list_mutation(
                    parent,
                    &[],
                    &[child],
                    previous_sibling,
                    next_sibling,
                );
            }
            self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
            self.record_host_child_slot_changes_from_snapshots(
                &mut effects,
                slot_assignment_snapshots,
            );
            self.record_slot_assignment_changes_from_snapshots(
                &mut effects,
                removed_shadow_slot_assignment_snapshots,
            );
            self.record_slot_changes_for_removed_shadow_tree_slots(
                &mut effects,
                &removal_context.shadow_slots,
            );
            self.finish_focus_tree_change(
                focus_before_remove,
                is_atomic_move,
                preserve_blurring_focus,
                &mut effects,
            );
            return effects;
        }
        DomMutationEffects::default()
    }

    fn observer_removal_ancestors(&self, parent: DomHandle) -> Arc<[DomHandle]> {
        let mut ancestors = Vec::new();
        let mut current = Some(parent);
        while let Some(node) = current {
            ancestors.push(node);
            current = self.parent_node(node);
        }
        ancestors.into()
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

    /// Validate the resulting child sequence for an insertion into a document.
    pub fn validate_document_sequence(
        &self,
        parent: DomHandle,
        reference_child: Option<DomHandle>,
        inserted: &[DomHandle],
        skipped: &[DomHandle],
    ) -> bool {
        if !self.node(parent).is_some_and(Node::is_document) {
            return true;
        }

        let mut sequence = Vec::new();
        let mut inserted_emitted = false;
        for child in self.child_handles(parent) {
            if Some(child) == reference_child {
                sequence.extend_from_slice(inserted);
                inserted_emitted = true;
            }
            if skipped.contains(&child) {
                continue;
            }
            sequence.push(child);
        }
        if !inserted_emitted {
            sequence.extend_from_slice(inserted);
        }

        let mut saw_element = false;
        let mut saw_doctype = false;
        for handle in sequence {
            let Some(node) = self.node(handle) else {
                return false;
            };
            match node.node_type() {
                NodeType::Text | NodeType::CDataSection => return false,
                NodeType::Element => {
                    if saw_element {
                        return false;
                    }
                    saw_element = true;
                }
                NodeType::DocumentType => {
                    if saw_doctype || saw_element {
                        return false;
                    }
                    saw_doctype = true;
                }
                _ => {}
            }
        }
        true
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
        let reference_child = if reference_child == Some(child) {
            self.node(child).and_then(Node::next_sibling)
        } else {
            reference_child
        };
        let old_owner_document = self.owner_document_handle(child);
        let records_enabled = self.mutation_records_enabled();
        let inserted_fragment_children = self
            .node(child)
            .filter(|node| node.is_document_fragment())
            .map(|_| self.child_handles(child).collect::<Vec<_>>())
            .unwrap_or_default();
        let single_child_was_connected_before_insert =
            inserted_fragment_children.is_empty() && self.is_connected(child);
        let implicit_removal_slot_state = inserted_fragment_children
            .is_empty()
            .then(|| {
                self.node(child)
                    .and_then(Node::parent_node)
                    .filter(|old_parent| *old_parent != parent || reference_child != Some(child))
                    .map(|old_parent| {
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
                        let removal_context = self.subtree_removal_context(child);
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
                    })
            })
            .flatten();
        let removal_record = if inserted_fragment_children.is_empty() {
            self.node(child)
                .and_then(Node::parent_node)
                .filter(|old_parent| *old_parent != parent || reference_child != Some(child))
                .map(|old_parent| {
                    let previous_sibling = self.node(child).and_then(Node::prev_sibling);
                    let next_sibling = self.node(child).and_then(Node::next_sibling);
                    (old_parent, vec![child], previous_sibling, next_sibling)
                })
        } else {
            let previous_sibling = inserted_fragment_children
                .first()
                .and_then(|handle| self.node(*handle).and_then(Node::prev_sibling));
            let next_sibling = inserted_fragment_children
                .last()
                .and_then(|handle| self.node(*handle).and_then(Node::next_sibling));
            Some((
                child,
                inserted_fragment_children.clone(),
                previous_sibling,
                next_sibling,
            ))
        };
        let observer_ancestors = self
            .mutation_observer_records_enabled
            .get()
            .then(|| {
                removal_record
                    .as_ref()
                    .map(|(parent, ..)| self.observer_removal_ancestors(*parent))
            })
            .flatten();
        let insertion_slot_assignment_snapshots = if self.shadow_root_handle(parent).is_none() {
            Vec::new()
        } else if inserted_fragment_children.is_empty() {
            let slot_name = self.slot_name_for_node(child);
            self.slot_assignment_snapshots_for_host_child_names(parent, child, &[&slot_name])
        } else {
            let mut snapshots = Vec::new();
            for &inserted_child in &inserted_fragment_children {
                let slot_name = self.slot_name_for_node(inserted_child);
                snapshots.extend(self.slot_assignment_snapshots_for_host_child_names(
                    parent,
                    inserted_child,
                    &[&slot_name],
                ));
            }
            snapshots
        };
        let inserted_roots = if inserted_fragment_children.is_empty() {
            vec![child]
        } else {
            inserted_fragment_children.clone()
        };
        let had_implicit_removal = removal_record.is_some();
        let parser_form_owner_resets =
            self.parser_form_owner_resets_for_removed_subtrees(&inserted_roots);
        let radio_form_owners = self.checked_radio_form_owners_before_tree_change(
            parent,
            &inserted_roots,
            &parser_form_owner_resets,
        );
        let inserted_option_owner_snapshots =
            self.option_owner_snapshots_in_subtrees(&inserted_roots);
        let option_selections_before_move =
            if is_atomic_move && !inserted_option_owner_snapshots.is_empty() {
                self.selected_options_before_move(parent, child)
            } else {
                Vec::new()
            };
        let inserted_shadow_slot_assignment_snapshots =
            self.slot_assignment_snapshots_for_inserted_shadow_tree_slots(parent, &inserted_roots);
        let previous_shadow_root = self.containing_shadow_root(child);
        let focus_before_insert = self.focus_before_tree_change(parent, &inserted_roots);
        let removed_textarea_value = removal_record.as_ref().map(|(old_parent, removed, _, _)| {
            (
                *old_parent,
                self.textarea_value_excluding_children(*old_parent, &[]),
                self.textarea_value_excluding_children(*old_parent, removed),
            )
        });
        let previous_textarea_value = match &removed_textarea_value {
            Some((old_parent, _, after)) if *old_parent == parent => after.clone(),
            _ => self.textarea_value_excluding_children(parent, &[]),
        };
        let candidate_changes = if is_atomic_move {
            self.dom
                .insert_before_preserving_state_with_stylesheet_candidate_changes(
                    parent,
                    child,
                    reference_child,
                )
        } else {
            self.dom
                .insert_before_with_stylesheet_candidate_changes(parent, child, reference_child)
        };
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
                &inserted_roots,
                had_implicit_removal,
                &parser_form_owner_resets,
            );
            self.normalize_selected_options_after_owner_select_changes(
                &inserted_option_owner_snapshots,
                &option_selections_before_move,
            );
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
            let inserted_shadow_hosts =
                self.record_inserted_subtree_candidates_in_subtrees(&inserted_roots);
            shadow_stylesheet_owner_changes.extend(
                self.sync_shadow_tree_scopes_for_inserted_subtrees(
                    &inserted_roots,
                    &inserted_shadow_hosts,
                    departed_connected_shadow_tree_document,
                ),
            );
            let previous_parent = removal_record.as_ref().map(|(parent, ..)| *parent);
            self.record_svg_id_subtree_change(parent, &inserted_roots);
            if let Some((old_parent, removed, ..)) = &removal_record {
                self.record_svg_id_subtree_change(*old_parent, removed);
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
                for &root in &inserted_roots {
                    self.note_tracked_layout_subtree(root);
                }
            }
            if let Some(document) = old_owner_document {
                self.update_document_target_from_url(document);
            }
            if new_owner_document != old_owner_document
                && let Some(document) = new_owner_document
            {
                self.update_document_target_from_url(document);
            }
            let mut effects =
                self.tree_insertion_effects(parent, child, &inserted_fragment_children);
            self.normalize_checked_radio_groups_after_form_owner_changes(
                &radio_form_owners,
                &mut effects,
            );
            for (select, previous_selection) in option_selections_before_move {
                let selection = self
                    .select_selected_option_elements(select)
                    .first()
                    .copied();
                if selection != previous_selection {
                    if let Some(option) = selection {
                        let _ = self.set_option_selectedness_preserving_dirty(option, true);
                    }
                    for option in previous_selection.into_iter().chain(selection) {
                        effects.mark_option_selectedness_change(option);
                    }
                }
            }
            effects.extend_stylesheet_candidate_changes(candidate_changes);
            effects.extend_stylesheet_owner_changes(shadow_stylesheet_owner_changes);
            if let Some((old_parent, before, after)) = removed_textarea_value {
                effects.record_textarea_value_change(old_parent, before.as_ref(), after.as_ref());
            }
            effects.record_textarea_value_change(
                parent,
                previous_textarea_value.as_ref(),
                self.textarea_value_excluding_children(parent, &[]).as_ref(),
            );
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
                if let Some(ancestors) = observer_ancestors {
                    for &node in &removed_nodes {
                        effects.mark_observer_subtree_removal(node, Arc::clone(&ancestors));
                    }
                }
                if records_enabled {
                    effects.mark_child_list_mutation(
                        old_parent,
                        &[],
                        &removed_nodes,
                        previous_sibling,
                        next_sibling,
                    );
                } else {
                    effects.mark_style_child_list_mutation(
                        old_parent,
                        &[],
                        &removed_nodes,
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
                let previous_sibling = self.node(child).and_then(Node::prev_sibling);
                let next_sibling = self.node(child).and_then(Node::next_sibling);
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
                        &inserted_fragment_children,
                        &[],
                        previous_sibling,
                        next_sibling,
                    );
                } else {
                    effects.mark_style_child_list_mutation(
                        parent,
                        &inserted_fragment_children,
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
                &inserted_roots,
            );
            self.finish_focus_tree_change(focus_before_insert, is_atomic_move, false, &mut effects);
            return effects;
        }
        DomMutationEffects::default()
    }

    fn option_owner_snapshots_in_subtrees(
        &self,
        roots: &[DomHandle],
    ) -> Vec<(DomHandle, Option<DomHandle>, bool)> {
        roots
            .iter()
            .flat_map(|root| {
                self.collect_matching_elements(*root, true, |handle| {
                    self.is_html_element_named(handle, "option")
                })
            })
            .map(|option| {
                let selected = self
                    .node(option)
                    .and_then(Node::as_element)
                    .is_some_and(Element::selected);
                (
                    option,
                    self.option_nearest_ancestor_select(option),
                    selected,
                )
            })
            .collect()
    }

    fn normalize_selected_options_after_owner_select_changes(
        &mut self,
        snapshots: &[(DomHandle, Option<DomHandle>, bool)],
        option_selections_before_move: &[(DomHandle, Option<DomHandle>)],
    ) {
        // A single select can expose an implicitly selected option. Materialize
        // it once the move succeeds so a reorder cannot pick a different option.
        for &(_, selection) in option_selections_before_move {
            if let Some(option) = selection {
                let _ = self.set_option_selectedness_preserving_dirty(option, true);
            }
        }
        for &(option, previous_select, was_selected) in snapshots {
            let current_select = self.option_nearest_ancestor_select(option);
            if previous_select == current_select {
                continue;
            }
            // A change in the option list runs the selectedness algorithm again,
            // including the fallback after an explicit selectedIndex = -1.
            for select in previous_select.into_iter().chain(current_select) {
                if self
                    .node(select)
                    .and_then(Node::as_element)
                    .is_some_and(Element::select_explicit_none)
                {
                    let _ = self.set_select_explicit_none_state(select, false);
                }
            }
            let Some(select) = current_select else {
                continue;
            };
            let was_selected = option_selections_before_move
                .iter()
                .find(|(select, _)| Some(*select) == previous_select)
                .map_or(was_selected, |(_, selection)| *selection == Some(option));
            if !was_selected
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

    fn selected_options_before_move(
        &self,
        parent: DomHandle,
        child: DomHandle,
    ) -> Vec<(DomHandle, Option<DomHandle>)> {
        let old_select = self
            .parent_node(child)
            .and_then(|old_parent| self.dom.option_select_for_parent(old_parent));
        let new_select = self.dom.option_select_for_parent(parent);
        old_select
            .into_iter()
            .chain(new_select.filter(|&select| Some(select) != old_select))
            .filter(|&select| {
                self.node(select)
                    .and_then(Node::as_element)
                    .is_some_and(|element| !element.has_attribute_ns("", "multiple"))
            })
            .map(|select| {
                let selection = self
                    .select_selected_option_elements(select)
                    .first()
                    .copied();
                (select, selection)
            })
            .collect()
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
        let textarea = self.parent_node(handle).and_then(|parent| {
            self.textarea_value_excluding_children(parent, &[])
                .map(|value| (parent, value))
        });
        let records_enabled = self.mutation_records_enabled();
        let Some(text) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_text_mut())
        else {
            return DomMutationEffects::default();
        };
        let old_value = records_enabled.then(|| text.value().clone());
        text.append_data(value);
        let mut effects = self.text_data_mutation_effects(handle, records_enabled, old_value);
        if let Some((parent, before)) = textarea {
            effects.record_textarea_value_change(
                parent,
                Some(&before),
                self.textarea_value_excluding_children(parent, &[]).as_ref(),
            );
        }
        effects
    }

    fn text_data_mutation_effects(
        &mut self,
        handle: DomHandle,
        records_enabled: bool,
        old_value: Option<crate::native::DomStringValue>,
    ) -> DomMutationEffects {
        self.record_mutation(MutationScope::QueryState, [handle]);
        let mut effects = self.node_update_effects(handle);
        effects.mark_style_character_data_mutation(handle);
        if let Some(parent) = self.parent_node(handle) {
            self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
        }
        if records_enabled {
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
            NodeType::Text
            | NodeType::CDataSection
            | NodeType::Comment
            | NodeType::ProcessingInstruction => {
                self.set_character_data_value_effects(handle, value.into(), false)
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
                    effects.merge(self.append_child_effects(handle, text_handle));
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
            NodeType::DocumentType => DomMutationEffects::default(),
        }
    }

    /// Replace the native DOMString and collect the same effects for UTF-8 and
    /// UTF-16 callers. CharacterData edits may queue a record even when equal.
    pub fn set_character_data_value_effects(
        &mut self,
        handle: DomHandle,
        value: crate::native::DomStringValue,
        force_mutation_record: bool,
    ) -> DomMutationEffects {
        self.set_character_data_value_effects_with_attribute_update(
            handle,
            value,
            force_mutation_record,
            true,
        )
    }

    /// Attribute-driven PI serialization replaces CharacterData, but must not
    /// reparse the attribute map it just serialized (DOM's suppress flag).
    pub fn set_processing_instruction_attributes_effects(
        &mut self,
        handle: DomHandle,
        attributes: crate::native::ProcessingInstructionAttributes,
    ) -> DomMutationEffects {
        let value = attributes.serialize();
        let Some(instruction) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_processing_instruction_mut())
        else {
            return DomMutationEffects::default();
        };
        instruction.replace_attributes(attributes);
        self.set_character_data_value_effects_with_attribute_update(handle, value, true, false)
    }

    fn set_character_data_value_effects_with_attribute_update(
        &mut self,
        handle: DomHandle,
        value: crate::native::DomStringValue,
        force_mutation_record: bool,
        update_processing_instruction_attributes: bool,
    ) -> DomMutationEffects {
        let Some(node) = self.node(handle) else {
            return DomMutationEffects::default();
        };
        let Some(previous) = node.character_data_value() else {
            return DomMutationEffects::default();
        };
        let changed = previous != &value;
        let should_record = self.mutation_records_enabled() && (changed || force_mutation_record);
        let old_value = should_record.then(|| previous.clone());
        let is_text = matches!(node.node_type(), NodeType::Text | NodeType::CDataSection);
        let attributes = (update_processing_instruction_attributes
            && node.as_processing_instruction().is_some())
        .then(|| crate::native::ProcessingInstructionAttributes::from_data(&value));
        if let Some(attributes) = attributes {
            self.node_mut(handle)
                .and_then(|node| node.data_mut().as_processing_instruction_mut())
                .expect("the captured node is a processing instruction")
                .replace_attributes(attributes);
        }
        let textarea = if changed && is_text {
            self.parent_node(handle).and_then(|parent| {
                self.textarea_value_excluding_children(parent, &[])
                    .map(|value| (parent, value))
            })
        } else {
            None
        };
        let mut effects = if changed {
            *self
                .node_mut(handle)
                .and_then(Node::character_data_value_mut)
                .unwrap() = value;
            self.record_mutation(MutationScope::QueryState, [handle]);
            let mut effects = self.node_update_effects(handle);
            if is_text {
                effects.mark_style_character_data_mutation(handle);
                if let Some((parent, before)) = textarea {
                    effects.record_textarea_value_change(
                        parent,
                        Some(&before),
                        self.textarea_value_excluding_children(parent, &[]).as_ref(),
                    );
                }
            }
            effects
        } else {
            DomMutationEffects::default()
        };
        // DOM replace data runs the parent's children changed steps even for
        // comments, processing instructions and replacements with equal data.
        if let Some(parent) = self.parent_node(handle) {
            self.mark_stylesheet_owner_contents_change_for_parent(&mut effects, parent);
        }
        if should_record {
            effects.mark_character_data_mutation(handle, old_value);
        }
        effects
    }

    pub fn connected_script_handles(&self, root: DomHandle) -> Vec<DomHandle> {
        let mut handles = Vec::new();
        self.collect_script_handles_in_shadow_including_subtree(root, true, &mut handles);
        handles
    }

    pub fn script_handles_in_subtree(&self, root: DomHandle) -> Vec<DomHandle> {
        let mut handles = Vec::new();
        self.collect_script_handles_in_shadow_including_subtree(root, false, &mut handles);
        handles
    }

    fn collect_script_handles_in_shadow_including_subtree(
        &self,
        root: DomHandle,
        connected_only: bool,
        out: &mut Vec<DomHandle>,
    ) {
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            let Some(node) = self.node(handle) else {
                continue;
            };
            if node.is_script_element() && (!connected_only || node.flags().connected()) {
                out.push(handle);
            }
            stack.extend(self.child_handles_reversed(handle));
            if let Some(shadow_root) = self.shadow_root_handle(handle) {
                stack.push(shadow_root);
            }
        }
    }

    pub fn snapshot_document(&self) -> NativeDom {
        self.dom.clone()
    }

    pub(super) fn tree_insertion_effects(
        &self,
        parent: DomHandle,
        child: DomHandle,
        inserted_fragment_children: &[DomHandle],
    ) -> DomMutationEffects {
        let mut effects = DomMutationEffects::changed();
        if self.node(child).is_some_and(Node::is_document_fragment) {
            for &inserted_child in inserted_fragment_children {
                effects.mark_connected_root(inserted_child);
                if self.is_script_element(inserted_child) {
                    effects.mark_script_prepare_trigger(
                        inserted_child,
                        ScriptPrepareTriggerKind::Connected,
                    );
                } else if self.subtree_can_contain_connected_scripts(inserted_child) {
                    effects.mark_connected_script_root(inserted_child);
                }
            }
        } else if self.is_script_element(child) {
            effects.mark_connected_root(child);
            effects.mark_script_prepare_trigger(child, ScriptPrepareTriggerKind::Connected);
        } else if self.subtree_can_contain_connected_scripts(child) {
            effects.mark_connected_root(child);
            effects.mark_connected_script_root(child);
        } else {
            effects.mark_connected_root(child);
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
        self.dom.light_subtree_handles(child, true).all(|handle| {
            self.node(handle).is_some_and(|node| {
                node.is_text()
                    || node.as_element().is_some_and(|element| {
                        (element.is_html_element("div") || element.is_html_element("span"))
                            && element.custom_element_is_name().is_none()
                            // Even a plain descendant can mask an external form owner by ID.
                            && !element.has_attribute_ns("", "id")
                            && !element.popover_open()
                            && self.shadow_root_handle(handle).is_none()
                    })
            })
        })
    }

    fn subtree_can_contain_connected_scripts(&self, root: DomHandle) -> bool {
        self.dom.first_child(root).is_some()
            || self
                .shadow_root_handle(root)
                .is_some_and(|shadow_root| self.dom.first_child(shadow_root).is_some())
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
