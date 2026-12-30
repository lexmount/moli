use super::super::{AttributeChangedReactionPolicy, PostConnectionSteps};
use super::{
    insertion_plan::TreeInsertionPlan,
    policy::{TreeMutationSideEffectSource, TreeMutationSourceProfile, TreeReactionDispatchPolicy},
};
use crate::{
    custom_elements,
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::DomMutationEffects,
    mutation_coordinator::{ConnectedScriptMutationPolicy, RuntimeMutationOptions},
    native_bridge::PageScriptHost,
};

impl DocumentRuntime {
    pub(super) fn dispatch_tree_insertion_side_effects_after_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        profile: TreeMutationSourceProfile,
    ) {
        match profile.source {
            TreeMutationSideEffectSource::JsDomApi => {
                self.dispatch_tree_insertion_immediate_side_effects_after_change(
                    scope,
                    host_ptr,
                    insertion_plan,
                    profile,
                    None,
                );
            }
            TreeMutationSideEffectSource::ParserTreeSink => {
                self.dispatch_parser_tree_insertion_side_effects_after_change(
                    scope,
                    host_ptr,
                    insertion_plan,
                    profile,
                );
            }
        }
    }

    pub(super) fn dispatch_tree_insertion_pre_reaction_followups_after_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
    ) {
        self.reset_non_dirty_textarea_selection_after_child_list_change(insertion_plan.parent);
        if let Some(live_range_plan) = insertion_plan.live_range_plan.as_ref() {
            self.apply_live_range_pre_insert_plan(scope, host_ptr, live_range_plan);
        }
    }

    pub(super) fn dispatch_tree_insertion_immediate_side_effects_after_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        profile: TreeMutationSourceProfile,
        steps: Option<PostConnectionSteps>,
    ) {
        self.dispatch_tree_insertion_pre_reaction_followups_after_change(
            scope,
            host_ptr,
            insertion_plan,
        );
        self.sync_shadow_root_adopted_style_sheets_after_insertion_adoption(
            scope,
            host_ptr,
            insertion_plan,
        );
        self.dispatch_tree_insertion_custom_element_reactions(
            scope,
            host_ptr,
            insertion_plan,
            profile,
            steps,
        );
        self.queue_tree_insertion_resource_followups(
            scope,
            host_ptr,
            insertion_plan,
            profile.subresource_request_initiator_type(),
        );
        self.sync_tree_insertion_context_followups(scope, host_ptr, insertion_plan);
    }

    /// JS insertion keeps the destination child-list scope open during
    /// InsertedInto. Finish the DOM changes in tree order before observer
    /// delivery, dynamic script execution or any custom element callback.
    /// The streaming parser closes its scope before insertion notifications
    /// and continues to use its separate post-commit path.
    pub(super) fn apply_insertion_nonce_steps(
        &mut self,
        host_ptr: *mut PageScriptHost,
        plan: &mut TreeInsertionPlan<'_>,
        effects: &mut DomMutationEffects,
        profile: TreeMutationSourceProfile,
    ) {
        if !effects.did_change()
            || !plan.subtree_plan.may_have_nonce
            || !profile.nonce_policy.hides_inserted_content_attributes()
            || !self.should_hide_inserted_nonce(host_ptr, plan.parent)
        {
            return;
        }
        let mut stack: Vec<_> = plan.insertion_roots.iter().rev().copied().collect();
        while let Some(handle) = stack.pop() {
            if let Some(nonce) = self.dom_host.get_attribute(handle, "nonce")
                && !nonce.is_empty()
            {
                let attribute = self.dom_host.set_attribute_effects(handle, "nonce", "");
                let _ = self
                    .dom_host
                    .set_cryptographic_nonce(handle, Some(nonce.clone()));
                if attribute.did_change() {
                    effects.merge_insertion_attribute(plan.parent, attribute);
                    plan.hidden_nonces.push((handle, nonce));
                }
            }
            self.push_child_handles(&mut stack, handle);
        }
    }

    fn dispatch_tree_insertion_custom_element_reactions(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        profile: TreeMutationSourceProfile,
        steps: Option<PostConnectionSteps>,
    ) {
        let enqueue_and_run = |scope: &mut v8::PinScope<'_, '_>| {
            // A script can insert or remove descendants synchronously. Queue
            // the original members first so nested operations see their FIFO.
            self.enqueue_tree_insertion_custom_element_reactions(
                scope,
                host_ptr,
                insertion_plan,
                profile.upgrade_connected_subtrees,
            );
            if let Some(steps) = steps {
                steps.run(self, scope, host_ptr);
            }
        };
        match profile.reaction_policy {
            TreeReactionDispatchPolicy::DispatchNow => {
                custom_elements::with_custom_element_reaction_scope(
                    scope,
                    host_ptr,
                    enqueue_and_run,
                );
            }
            TreeReactionDispatchPolicy::AppendToCurrentQueue => enqueue_and_run(scope),
        }
    }

    fn enqueue_tree_insertion_custom_element_reactions(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        upgrade_connected_subtrees: bool,
    ) {
        let was_connected = insertion_plan.was_lifecycle_connected_before_insert();
        // An ordinary insert removes the node even when both parents are in
        // the same connected tree. Only moveBefore preserves connection and
        // schedules the separate connectedMoveCallback sequence.
        if was_connected
            && !insertion_plan.state_preserving_move
            && !insertion_plan.inserting_fragment_children
        {
            self.enqueue_disconnection_for_moved_roots(
                scope,
                host_ptr,
                &insertion_plan.lifecycle_connected_roots_before_insert,
                insertion_plan.adoption.crosses_documents(),
            );
        }
        custom_elements::apply_registry_association_retargets(
            host_ptr,
            &insertion_plan.adoption.custom_elements().registry_retargets,
        );
        custom_elements::enqueue_adopted_callbacks(
            scope,
            host_ptr,
            &insertion_plan.adoption.custom_elements().targets,
        );
        if !insertion_plan.state_preserving_move {
            self.enqueue_custom_element_connected_callbacks(
                scope,
                host_ptr,
                insertion_plan.insertion_roots,
                upgrade_connected_subtrees,
            );
        }
        for (handle, old) in &insertion_plan.hidden_nonces {
            custom_elements::enqueue_attribute_changed_callback(
                scope,
                host_ptr,
                *handle,
                "nonce",
                None,
                Some(old.as_str()),
                Some(""),
            );
        }
        self.enforce_details_exclusivity_after_insertion(
            scope,
            host_ptr,
            &insertion_plan.subtree_plan.details,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
        );
        // Association and disabled-state callbacks both require an upgraded
        // element. Check all registries after adoption and details processing,
        // before walking the inserted subtrees for either callback.
        if unsafe { &*host_ptr }.custom_elements_subtree_lifecycle_quiescent() {
            return;
        }
        let is_lifecycle_connected = insertion_plan
            .insertion_roots
            .iter()
            .any(|root| self.is_custom_element_lifecycle_connected(*root));
        self.enqueue_custom_element_form_association_callbacks_in_subtrees(
            scope,
            host_ptr,
            insertion_plan.insertion_roots,
        );
        self.enqueue_custom_element_form_association_callbacks_for_form_owner_subtrees(
            scope,
            host_ptr,
            insertion_plan.insertion_roots,
        );
        if was_connected || is_lifecycle_connected {
            self.enqueue_custom_element_form_disabled_callbacks_in_subtrees(
                scope,
                host_ptr,
                insertion_plan.insertion_roots,
            );
        }
        if !was_connected
            && !is_lifecycle_connected
            && self.tree_mutation_may_change_detached_fieldset_disabled_state(
                host_ptr,
                insertion_plan.parent,
                insertion_plan.insertion_roots,
            )
        {
            self.enqueue_custom_element_form_disabled_callbacks_in_subtrees(
                scope,
                host_ptr,
                insertion_plan.insertion_roots,
            );
        }
    }

    pub(super) fn hide_inserted_nonce_content_attributes(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        roots: &[DomHandle],
        reaction_policy: TreeReactionDispatchPolicy,
    ) {
        let mut stack = roots.to_vec();
        while let Some(handle) = stack.pop() {
            if let Some(nonce) = self.dom_host.get_attribute(handle, "nonce")
                && !nonce.is_empty()
            {
                let effects = self.dom_host.set_attribute_effects(handle, "nonce", "");
                let changed = self.apply_runtime_mutation_effects(
                    scope,
                    host_ptr,
                    effects,
                    // Hiding a parser-inserted script nonce is an internal
                    // connection side effect. It must not steal script
                    // ownership from the parser handoff path.
                    RuntimeMutationOptions::js_dom_api()
                        .with_connected_script_policy(ConnectedScriptMutationPolicy::DeferToOwner),
                );
                let _ = self
                    .dom_host
                    .set_cryptographic_nonce(handle, Some(nonce.clone()));
                if changed {
                    match reaction_policy {
                        TreeReactionDispatchPolicy::DispatchNow => {
                            custom_elements::dispatch_attribute_changed_callback(
                                scope,
                                host_ptr,
                                handle,
                                "nonce",
                                None,
                                Some(nonce.as_str()),
                                Some(""),
                            );
                        }
                        TreeReactionDispatchPolicy::AppendToCurrentQueue => {
                            custom_elements::enqueue_attribute_changed_callback(
                                scope,
                                host_ptr,
                                handle,
                                "nonce",
                                None,
                                Some(nonce.as_str()),
                                Some(""),
                            );
                        }
                    }
                }
            }
            self.push_child_handles(&mut stack, handle);
        }
    }
}
