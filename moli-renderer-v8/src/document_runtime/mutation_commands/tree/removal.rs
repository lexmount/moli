use super::super::{dom_binding_timing_started, record_dom_binding_timing};
use super::{
    node_iterators::NodeIteratorRemovalPlan, policy::TreeMutationSourceProfile,
    resources::ImageRelevantMutationPlan,
};
use crate::{
    custom_elements,
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::{DomMutationEffects, Node},
    mutation_coordinator::RuntimeMutationOptions,
    native_bridge::PageScriptHost,
};

pub(super) struct TreeRemovalPlan {
    pub(super) parent: DomHandle,
    pub(super) root: DomHandle,
    pub(super) lifecycle_connected_roots_before_remove: Vec<DomHandle>,
    pub(super) focus_reset_handle_before_remove: Option<DomHandle>,
    pub(super) live_range_removal_index: Option<u32>,
    pub(super) live_range_previous_sibling: Option<DomHandle>,
    pub(super) node_iterator_plan: Option<NodeIteratorRemovalPlan>,
    pub(super) registry_retargets: Vec<custom_elements::RegistryAssociationRetarget>,
    pub(super) image_relevant_mutation_plan: ImageRelevantMutationPlan,
}

impl DocumentRuntime {
    pub(super) fn tree_removal_plan(
        &self,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        root: DomHandle,
    ) -> TreeRemovalPlan {
        let roots = std::slice::from_ref(&root);
        let lifecycle_connected_roots_before_remove = roots
            .iter()
            .copied()
            .filter(|handle| self.is_custom_element_lifecycle_connected(*handle))
            .collect::<Vec<_>>();
        let focus_reset_handle_before_remove = self
            .focus_reset_handle_before_tree_change(roots, &lifecycle_connected_roots_before_remove);
        let live_range_removal_index = if unsafe { &mut *host_ptr }.live_ranges_is_empty() {
            None
        } else {
            self.dom_host
                .child_index(parent, root)
                .map(|index| index as u32)
        };
        let live_range_previous_sibling = live_range_removal_index
            .and_then(|_| self.dom_host.node(root).and_then(Node::prev_sibling));
        let node_iterator_plan = if unsafe { &*host_ptr }.node_iterators_is_empty() {
            None
        } else {
            self.node_iterator_pre_remove_plan(parent, root)
        };
        let registry_retargets =
            custom_elements::registry_association_retargets_before_removal(host_ptr, root);
        let image_relevant_mutation_plan =
            self.image_relevant_mutation_plan_before_remove(parent, root);
        TreeRemovalPlan {
            parent,
            root,
            lifecycle_connected_roots_before_remove,
            focus_reset_handle_before_remove,
            live_range_removal_index,
            live_range_previous_sibling,
            node_iterator_plan,
            registry_retargets,
            image_relevant_mutation_plan,
        }
    }

    pub(super) fn apply_tree_removal_node_iterator_plan_if_changed(
        &self,
        host_ptr: *mut PageScriptHost,
        removal_plan: &TreeRemovalPlan,
        effects: &DomMutationEffects,
    ) {
        if effects.did_change()
            && let Some(node_iterator_plan) = removal_plan.node_iterator_plan.as_ref()
        {
            self.apply_node_iterator_pre_remove_plan(host_ptr, node_iterator_plan);
        }
    }

    pub(crate) fn remove_child(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        self.remove_child_with_source_profile(
            scope,
            host_ptr,
            parent,
            child,
            TreeMutationSourceProfile::js_dom_api(),
        )
    }

    pub(crate) fn remove_child_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        self.remove_child_with_source_profile(
            scope,
            host_ptr,
            parent,
            child,
            TreeMutationSourceProfile::js_dom_api_appending_to_current_reaction_queue(),
        )
    }

    pub(crate) fn remove_children_for_replacement(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        children: &[DomHandle],
    ) {
        // Preserve the per-child path if script or the debugger can observe a
        // partially emptied tree. Otherwise publish one batch for replace-all.
        if children.len() > 1
            && !unsafe { &*host_ptr }.has_dom_debugger_dom_breakpoints()
            && self
                .focus_reset_handle_before_tree_change(children, children)
                .is_none()
            && self
                .dom_host
                .child_browsing_context_host_candidate_handles_in_subtree_in_document_order(parent)
                .is_empty()
        {
            if !self.try_remove_all_children(scope, host_ptr, parent, children) {
                self.remove_children_with_combined_effects(scope, host_ptr, parent, children);
            }
        } else {
            for &child in children {
                self.remove_child_appending_to_current_reaction_queue(
                    scope, host_ptr, parent, child,
                );
            }
        }
    }

    // Only enter from replace-all after ruling out focus, debugger and
    // child browsing context work. Keep the sequential plans whenever
    // something needs the old location or an ordered per-root followup.
    fn try_remove_all_children(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        children: &[DomHandle],
    ) -> bool {
        let host = unsafe { &mut *host_ptr };
        if !host.node_iterators_is_empty()
            || !host.live_ranges_is_empty()
            || !host.custom_elements_subtree_lifecycle_quiescent()
            || host.has_explicit_custom_element_registry_associations()
            || host.has_pending_pointer_capture_targets()
            || self.removal_needs_resource_followups(children)
        {
            return false;
        }
        let effects = {
            let _guard = self.enter_structural_mutation();
            self.dom_host
                .try_remove_all_children_effects(parent, children)
        };
        let Some(effects) = effects else {
            return false;
        };
        if self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        ) {
            self.reset_non_dirty_textarea_selection_after_child_list_change(parent);
        }
        true
    }

    /// Implements the DOM all-children removal used by `Document::open()`.
    ///
    /// The structural work still runs through the ordinary removal owner so
    /// ranges, focus, stylesheet candidates, child browsing contexts, and
    /// custom-element reactions cannot drift from `removeChild()`. Applying
    /// the collected effects once also preserves the DOM replace-all observer
    /// contract: one record containing every removed document child.
    pub(crate) fn remove_all_children_for_document_replacement(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
    ) -> bool {
        let removed_children = self.dom_host.child_handles(parent).collect::<Vec<_>>();
        self.remove_children_with_combined_effects(scope, host_ptr, parent, &removed_children)
    }

    fn remove_children_with_combined_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        children: &[DomHandle],
    ) -> bool {
        let mut removal_plans = Vec::with_capacity(children.len());
        let mut removed_children = Vec::with_capacity(children.len());
        let mut combined_effects = DomMutationEffects::default();
        let mut prepublished_removals = Vec::new();
        for &child in children {
            if self.dom_host.parent_node(child) != Some(parent) {
                continue;
            }
            let removal_plan = self.tree_removal_plan(host_ptr, parent, child);
            prepublished_removals
                .extend(self.break_on_dom_debugger_before_tree_removal(host_ptr, parent, child));
            let mut effects = self.remove_child_effects_in_structural_scope(parent, child);
            if !effects.did_change() {
                continue;
            }
            self.apply_tree_removal_node_iterator_plan_if_changed(
                host_ptr,
                &removal_plan,
                &effects,
            );
            unsafe { &mut *host_ptr }.note_focus_state_changes(&effects.take_focus_state_changes());
            combined_effects.merge_distinct_child_removal(effects);
            removed_children.push(child);
            removal_plans.push(removal_plan);
        }
        if removed_children.is_empty() {
            return false;
        }
        combined_effects.coalesce_child_list_removals(parent, &removed_children);

        let changed = self.apply_runtime_mutation_effects_with_prepublished_removals(
            scope,
            host_ptr,
            combined_effects,
            RuntimeMutationOptions::js_dom_api(),
            prepublished_removals,
        );
        if changed {
            let profile =
                TreeMutationSourceProfile::js_dom_api_appending_to_current_reaction_queue();
            for removal_plan in &removal_plans {
                self.dispatch_tree_removal_side_effects_after_change(
                    scope,
                    host_ptr,
                    removal_plan,
                    profile,
                );
            }
        }
        changed
    }

    pub(super) fn remove_child_with_source_profile(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        source_profile: TreeMutationSourceProfile,
    ) -> bool {
        let started = dom_binding_timing_started();
        let removal_plan = self.tree_removal_plan(host_ptr, parent, child);
        let prepublished_removals =
            self.break_on_dom_debugger_before_tree_removal(host_ptr, parent, child);
        let effects = self.remove_child_effects_in_structural_scope(parent, child);
        self.apply_tree_removal_node_iterator_plan_if_changed(host_ptr, &removal_plan, &effects);
        let changed = self.apply_runtime_mutation_effects_with_prepublished_removals(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
            prepublished_removals,
        );
        if changed {
            self.dispatch_tree_removal_side_effects_after_change(
                scope,
                host_ptr,
                &removal_plan,
                source_profile,
            );
        }
        record_dom_binding_timing("dom.removeChild", started);
        changed
    }
}
