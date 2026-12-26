use super::super::{
    dom_binding_timing_started, finish_runtime_mutation_effects, record_dom_binding_timing,
};
use super::{
    custom_element_lifecycle::DisabledGroupLegend,
    focus::TreeFocusRemovalPlan,
    form_control_state::TreeRemovalFormState,
    node_iterators::NodeIteratorRemovalPlan,
    policy::{TreeMutationObserverPolicy, TreeMutationSourceProfile},
    resources::ImageRelevantMutationPlan,
};
use crate::{
    custom_elements,
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::{
        DomMutationEffects, DomStylesheetOwnerChange, DomStylesheetOwnerChangeKind, Node,
    },
    mutation_coordinator::RuntimeMutationOptions,
    native_bridge::PageScriptHost,
};

pub(super) struct TreeRemovalPlan {
    pub(super) parent: DomHandle,
    pub(super) root: DomHandle,
    pub(super) lifecycle_connected_roots_before_remove: Vec<DomHandle>,
    pub(super) disabled_group_legend: Option<DisabledGroupLegend>,
    pub(super) focus_removal: TreeFocusRemovalPlan,
    pub(super) live_range_removal_index: Option<u32>,
    pub(super) live_range_previous_sibling: Option<DomHandle>,
    pub(super) node_iterator_plan: Option<NodeIteratorRemovalPlan>,
    pub(super) registry_retargets: Vec<custom_elements::RegistryAssociationRetarget>,
    pub(super) image_relevant_mutation_plan: ImageRelevantMutationPlan,
    pub(super) form_state: TreeRemovalFormState,
}

impl DocumentRuntime {
    pub(super) fn tree_removal_plan(
        &self,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        root: DomHandle,
    ) -> TreeRemovalPlan {
        let form_state = self.tree_removal_form_state(root);
        self.tree_removal_plan_with_form_state(host_ptr, parent, root, form_state)
    }

    fn tree_removal_plan_with_form_state(
        &self,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        root: DomHandle,
        form_state: TreeRemovalFormState,
    ) -> TreeRemovalPlan {
        let roots = std::slice::from_ref(&root);
        let lifecycle_connected_roots_before_remove = roots
            .iter()
            .copied()
            .filter(|handle| self.is_custom_element_lifecycle_connected(*handle))
            .collect::<Vec<_>>();
        let focus_removal = self.tree_focus_removal_plan(host_ptr, roots);
        let live_range_removal_index =
            if !unsafe { &mut *host_ptr }.needs_live_tree_boundary_updates(std::iter::once(root)) {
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
        let disabled_group_legend =
            self.disabled_group_legend_before_remove(host_ptr, parent, root);
        TreeRemovalPlan {
            parent,
            root,
            lifecycle_connected_roots_before_remove,
            disabled_group_legend,
            focus_removal,
            live_range_removal_index,
            live_range_previous_sibling,
            node_iterator_plan,
            registry_retargets,
            image_relevant_mutation_plan,
            form_state,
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

    pub(crate) fn remove_all_children_for_document_replacement(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
    ) -> bool {
        self.remove_all_children_with_source_profile(
            scope,
            host_ptr,
            parent,
            TreeMutationSourceProfile::js_dom_api_appending_to_current_reaction_queue(),
            None,
        )
    }

    /// Remove all children before applying runtime effects. In particular,
    /// select fallback selection must not run between these removals.
    /// Positional plans still advance in tree order for ranges and iterators.
    pub(super) fn remove_all_children_with_source_profile(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        profile: TreeMutationSourceProfile,
        deferred_style_contents: Option<&mut Vec<DomStylesheetOwnerChange>>,
    ) -> bool {
        let children = self.dom_host.child_handles(parent).collect::<Vec<_>>();
        // Capture form state before any splice: even a read-only selectedness
        // query can choose a fallback from a partially removed select.
        let form_states = children
            .iter()
            .map(|&child| self.tree_removal_form_state(child))
            .collect::<Vec<_>>();
        let mut removal_plans = Vec::with_capacity(children.len());
        let mut removed_children = Vec::with_capacity(children.len());
        let mut combined_effects = DomMutationEffects::default();
        let mut prepublished_removals = Vec::new();
        for (&child, form_state) in children.iter().zip(form_states) {
            let removal_plan =
                self.tree_removal_plan_with_form_state(host_ptr, parent, child, form_state);
            prepublished_removals
                .extend(self.break_on_dom_debugger_before_tree_removal(host_ptr, parent, child));
            let mut effects = self.remove_child_effects_in_structural_scope(parent, child);
            if !effects.did_change() {
                continue;
            }
            self.apply_tree_focus_removal_plan(scope, host_ptr, &removal_plan.focus_removal);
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
        if profile.suppresses_observers() {
            combined_effects.suppress_child_list_mutations_for_target(parent);
        } else {
            combined_effects.coalesce_child_list_removals(parent, &removed_children);
        }

        let mut result = self.apply_runtime_mutation_effects_before_runtime_followups(
            scope,
            host_ptr,
            combined_effects,
            RuntimeMutationOptions::js_dom_api(),
            prepublished_removals,
        );
        if let Some(deferred) = deferred_style_contents {
            result.stylesheet_owner_changes.retain(|change| {
                if change.owner() == parent
                    && matches!(change.kind(), DomStylesheetOwnerChangeKind::Contents)
                {
                    deferred.push(change.clone());
                    return false;
                }
                true
            });
        }
        let changed = finish_runtime_mutation_effects(self, scope, host_ptr, result);
        if changed {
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

    /// Removal is observable even when the node will immediately be inserted
    /// again. Queue its reactions in the caller's scope while its old parent
    /// and form owner are gone; insertion then builds a fresh, read-only plan.
    pub(super) fn remove_insertion_roots(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        roots: &[DomHandle],
        profile: TreeMutationSourceProfile,
    ) -> bool {
        if profile.preserve_connection {
            return true;
        }
        // Preserve registry identity while the source parent is still known.
        // Detaching must not make an inherited document registry start using
        // the destination shadow root's scoped registry on reinsertion.
        if custom_elements::removal_may_need_registry_association_retargets(
            unsafe { &*host_ptr },
            roots,
        ) && let Some(document) = roots
            .first()
            .and_then(|root| self.dom_host.owner_document_handle(*root))
        {
            let targets = self.dom_host.adoption_targets_for_roots(roots, document);
            let registry_plan = custom_elements::adoption_plan_before_adoption(host_ptr, &targets);
            custom_elements::apply_registry_association_retargets(
                host_ptr,
                &registry_plan.registry_retargets,
            );
        }
        let fragment = self
            .dom_host
            .node(child)
            .is_some_and(Node::is_document_fragment);
        for &root in roots {
            let Some(old_parent) = self.dom_host.parent_node(root) else {
                continue;
            };
            let removal_profile = TreeMutationSourceProfile {
                // The ordinary removal steps still clear active focus. A
                // connected move can carry the current blur's common ancestor.
                preserve_blurring_focus: self.dom_host.is_connected(parent)
                    && self.dom_host.owner_document_handle(root)
                        == self.dom_host.owner_document_handle(parent),
                observers: if fragment || (profile.suppresses_observers() && old_parent == parent) {
                    TreeMutationObserverPolicy::Suppress
                } else {
                    TreeMutationObserverPolicy::Queue
                },
                ..profile
            };
            if !self.remove_child_with_source_profile(
                scope,
                host_ptr,
                old_parent,
                root,
                removal_profile,
            ) {
                return false;
            }
        }
        if fragment && !roots.is_empty() && self.dom_host.mutation_records_enabled() {
            let mut effects = DomMutationEffects::default();
            effects.queue_child_list_mutation(child, &[], roots, None, None);
            crate::observer_runtime::queue_mutation_records(
                scope,
                host_ptr,
                &self.dom_host,
                &effects,
            );
        }
        true
    }

    pub(super) fn remove_child_with_source_profile(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        source_profile: TreeMutationSourceProfile,
    ) -> bool {
        if self.dom_host.parent_node(child) != Some(parent) {
            return false;
        }
        if PageScriptHost::cancel_interceptions_before_tree_removal(scope, host_ptr, child)
            && self.dom_host.parent_node(child) != Some(parent)
        {
            return false;
        }
        let started = dom_binding_timing_started();
        let removal_plan = self.tree_removal_plan(host_ptr, parent, child);
        let prepublished_removals =
            self.break_on_dom_debugger_before_tree_removal(host_ptr, parent, child);
        let mut effects = if source_profile.preserve_blurring_focus {
            let _guard = self.enter_structural_mutation();
            self.dom_host
                .remove_child_effects_for_reinsertion(parent, child)
        } else {
            self.remove_child_effects_in_structural_scope(parent, child)
        };
        if effects.did_change() {
            self.apply_tree_focus_removal_plan(scope, host_ptr, &removal_plan.focus_removal);
        }
        if source_profile.suppresses_observers() {
            effects.suppress_child_list_mutations_for_target(parent);
        }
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
