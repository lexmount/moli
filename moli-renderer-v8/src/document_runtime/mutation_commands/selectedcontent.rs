use std::collections::HashMap;

use super::{
    StyloElementState, finish_runtime_mutation_effects, finish_runtime_script_start_candidate,
    tree::{TreeInsertionPlan, TreeInsertionPostConnectionStep, TreeReactionDispatchPolicy},
};
use crate::{
    custom_elements,
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::{DomMutationEffects, Node},
    mutation_coordinator::{
        ConnectedScriptMutationPolicy, RuntimeMutationOptions, ScriptStartRequest,
    },
    native_bridge::PageScriptHost,
    util::context_host_ptr_from_global_bridge,
};

pub(super) struct OptionOwnerSelection {
    option: DomHandle,
    select: DomHandle,
    was_selected: bool,
}

fn selectedcontent_update_microtask_callback(
    scope: &mut v8::PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Ok(value) = v8::Local::<v8::BigInt>::try_from(args.data()) else {
        return;
    };
    let (index, lossless) = value.u64_value();
    if !lossless {
        return;
    }
    let select = DomHandle::new(index as usize);
    if !unsafe { &mut *host_ptr }.take_pending_selectedcontent_update(select) {
        return;
    }
    let runtime: &mut DocumentRuntime = unsafe { &mut *host_ptr };
    let _ = runtime.rebuild_selectedcontents_in_reaction_scope(scope, host_ptr, select);
}

impl DocumentRuntime {
    pub(super) fn apply_tree_insertion_mutation_effects_with_post_connection_steps(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        effects: DomMutationEffects,
        options: RuntimeMutationOptions,
        reaction_policy: TreeReactionDispatchPolicy,
        run_post_connection_steps: bool,
        prepublished_removals: Vec<super::devtools_mutations::DevToolsDomPrepublishedRemoval>,
    ) -> bool {
        if effects.did_change() {
            self.run_media_source_insertion_steps(scope, host_ptr, insertion_plan);
            self.queue_selectedcontent_updates_for_tree_insertion(
                scope,
                host_ptr,
                insertion_plan,
                !run_post_connection_steps,
            );
        }
        if !run_post_connection_steps
            || !insertion_plan.requires_interleaved_post_connection_steps()
        {
            return self.apply_runtime_mutation_effects_with_prepublished_removals(
                scope,
                host_ptr,
                effects,
                options,
                prepublished_removals,
            );
        }

        let run_script_steps = matches!(
            options.connected_script_policy,
            ConnectedScriptMutationPolicy::PrepareAndStart
        );
        let script_start_requests = if run_script_steps {
            self.mutations
                .plan_connected_script_start_requests(&mut self.dom_host, &effects)
        } else {
            Vec::new()
        };
        let mut result = self.apply_runtime_mutation_effects_before_runtime_followups(
            scope,
            host_ptr,
            effects,
            options.with_connected_script_policy(ConnectedScriptMutationPolicy::DeferToOwner),
            prepublished_removals,
        );
        if result.did_change() {
            // Insertion makes the stylesheet available before any post-connection script.
            self.finish_stylesheet_mutation_effects(scope, host_ptr, &mut result);
            self.run_tree_insertion_post_connection_steps(
                scope,
                host_ptr,
                insertion_plan,
                script_start_requests,
                reaction_policy,
            );
        }
        finish_runtime_mutation_effects(self, scope, host_ptr, result)
    }

    pub(super) fn run_parser_tree_insertion_post_connection_steps(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
    ) {
        if insertion_plan.requires_interleaved_post_connection_steps() {
            self.queue_selectedcontent_updates_for_tree_insertion(
                scope,
                host_ptr,
                insertion_plan,
                false,
            );
            self.run_tree_insertion_post_connection_steps(
                scope,
                host_ptr,
                insertion_plan,
                Vec::new(),
                TreeReactionDispatchPolicy::AppendToCurrentQueue,
            );
        }
    }

    fn run_tree_insertion_post_connection_steps(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        script_start_requests: Vec<ScriptStartRequest>,
        reaction_policy: TreeReactionDispatchPolicy,
    ) {
        match reaction_policy {
            TreeReactionDispatchPolicy::DispatchNow => {
                custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                    self.run_tree_insertion_post_connection_steps_appending_to_current_reaction_queue(
                        scope,
                        host_ptr,
                        insertion_plan,
                        script_start_requests,
                    );
                });
            }
            TreeReactionDispatchPolicy::AppendToCurrentQueue => {
                self.run_tree_insertion_post_connection_steps_appending_to_current_reaction_queue(
                    scope,
                    host_ptr,
                    insertion_plan,
                    script_start_requests,
                );
            }
        }
    }

    fn run_tree_insertion_post_connection_steps_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        script_start_requests: Vec<ScriptStartRequest>,
    ) {
        let script_step_handles = insertion_plan
            .post_connection_steps
            .iter()
            .filter_map(|step| match step {
                TreeInsertionPostConnectionStep::Script(handle) => Some(*handle),
                _ => None,
            })
            .collect::<Vec<_>>();
        let (extra_script_requests, mut subtree_script_requests): (Vec<_>, Vec<_>) =
            script_start_requests
                .into_iter()
                .partition(|request| !script_step_handles.contains(&request.handle()));

        // A connected script parent can be prepared by a child insertion even
        // though it is outside the inserted subtree. It precedes every
        // descendant post-connection step in tree order.
        for request in extra_script_requests {
            self.run_script_start_request(scope, host_ptr, request);
        }

        for step in insertion_plan.post_connection_steps.iter().copied() {
            let handle = step.handle();
            if !self.dom_host.is_connected(handle) {
                continue;
            }
            let select = match step {
                TreeInsertionPostConnectionStep::Script(script) => {
                    let Some(index) = subtree_script_requests
                        .iter()
                        .position(|request| request.handle() == script)
                    else {
                        continue;
                    };
                    let request = subtree_script_requests.remove(index);
                    self.run_script_start_request(scope, host_ptr, request);
                    continue;
                }
                TreeInsertionPostConnectionStep::ChildFrame(frame) => {
                    // A later script can observe this frame before the regular
                    // insertion followups initialize the rest of the subtree.
                    if !subtree_script_requests.is_empty() {
                        unsafe { &mut *host_ptr }
                            .refresh_child_browsing_context_and_queue_ready_work(
                                scope, frame, false,
                            );
                    }
                    continue;
                }
                TreeInsertionPostConnectionStep::MetaElement(meta) => {
                    self.apply_default_style_pragma(unsafe { &mut *host_ptr }, meta);
                    continue;
                }
                TreeInsertionPostConnectionStep::SelectedContent { .. } => self
                    .dom_host
                    .selectedcontent_nearest_ancestor_select(handle),
                TreeInsertionPostConnectionStep::OptionElement { .. } => self
                    .dom_host
                    .option_nearest_ancestor_select(handle)
                    .filter(|&select| !self.is_multiple_select(select)),
            };
            // Earlier post-connection steps can queue or consume the update.
            if let Some(select) = select
                && unsafe { &mut *host_ptr }.take_pending_selectedcontent_update(select)
            {
                let _ = self.rebuild_selectedcontents_appending_to_current_reaction_queue(
                    scope, host_ptr, select,
                );
            }
        }
    }

    fn run_script_start_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        request: ScriptStartRequest,
    ) {
        if request.clears_force_async() {
            let _ = self
                .dom_host
                .set_script_force_async(request.handle(), false);
        }
        let candidate = self
            .mutations
            .collect_connected_script_start_candidate(&self.dom_host, request.handle());
        if let Some(candidate) = candidate {
            finish_runtime_script_start_candidate(self, scope, host_ptr, candidate);
        }
    }

    pub(crate) fn sync_selectedcontents_for_select_in_reaction_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
    ) -> bool {
        if self.is_multiple_select(select) {
            return self.sync_multiselect_option_clones(host_ptr, select, None);
        }
        self.rebuild_selectedcontents_in_reaction_scope(scope, host_ptr, select)
    }

    pub(super) fn rebuild_selectedcontents_in_reaction_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
    ) -> bool {
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            self.rebuild_selectedcontents_appending_to_current_reaction_queue(
                scope, host_ptr, select,
            )
        })
    }

    pub(crate) fn sync_selectedcontents_after_parser_option_finished(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        option: DomHandle,
    ) -> bool {
        self.sync_selectedcontents_for_selected_option(scope, host_ptr, option)
    }

    fn sync_selectedcontents_for_selected_option(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        option: DomHandle,
    ) -> bool {
        let Some(select) = self.dom_host.option_nearest_ancestor_select(option) else {
            return false;
        };
        if self.is_multiple_select(select)
            || self
                .dom_host
                .select_selectedcontent_elements(select)
                .is_empty()
        {
            return false;
        }
        if self
            .dom_host
            .select_selected_option_elements(select)
            .first()
            .copied()
            != Some(option)
        {
            return false;
        }
        self.rebuild_selectedcontents_appending_to_current_reaction_queue(scope, host_ptr, select)
    }

    fn queue_selectedcontent_updates_for_tree_insertion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
        is_atomic_move: bool,
    ) {
        self.queue_selectedcontent_updates_after_option_owner_change(
            scope,
            host_ptr,
            &insertion_plan.option_owner_selections,
        );
        let mut selected_options = HashMap::new();
        for &step in &insertion_plan.post_connection_steps {
            let connected = self.dom_host.is_connected(step.handle());
            let select = match step {
                TreeInsertionPostConnectionStep::SelectedContent {
                    handle,
                    previous_select,
                } if connected => self
                    .dom_host
                    .selectedcontent_nearest_ancestor_select(handle)
                    .filter(|&select| !is_atomic_move || previous_select != Some(select)),
                TreeInsertionPostConnectionStep::OptionElement {
                    handle,
                    previous_select,
                } => self
                    .dom_host
                    .option_nearest_ancestor_select(handle)
                    .filter(|&select| {
                        if self.is_multiple_select(select) {
                            if !connected && !is_atomic_move {
                                return false;
                            }
                            // Reordering existing options changes the order of the clones.
                            return previous_select != Some(select)
                                || insertion_plan.parent == select
                                || self
                                    .dom_host
                                    .dom()
                                    .is_ancestor(select, insertion_plan.parent);
                        }
                        if !connected || (is_atomic_move && previous_select == Some(select)) {
                            return false;
                        }
                        let selected_option =
                            *selected_options.entry(select).or_insert_with(|| {
                                if self
                                    .dom_host
                                    .select_selectedcontent_elements(select)
                                    .is_empty()
                                {
                                    return None;
                                }
                                self.dom_host
                                    .select_selected_option_elements(select)
                                    .first()
                                    .copied()
                            });
                        selected_option == Some(handle)
                            || (insertion_plan.cleared_select_before_insert == Some(select)
                                && previous_select != Some(select)
                                && selected_option.is_some())
                    }),
                TreeInsertionPostConnectionStep::SelectedContent { .. }
                | TreeInsertionPostConnectionStep::Script(_)
                | TreeInsertionPostConnectionStep::ChildFrame(_)
                | TreeInsertionPostConnectionStep::MetaElement(_) => None,
            };
            if let Some(select) = select {
                self.queue_selectedcontent_update_microtask(scope, host_ptr, select);
            }
        }
    }

    fn queue_selectedcontent_update_microtask(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
    ) {
        if self.is_multiple_select(select)
            && self
                .dom_host
                .node(select)
                .and_then(Node::as_element)
                .is_some_and(|element| element.select_children_parsing())
        {
            return;
        }
        if !unsafe { &mut *host_ptr }.mark_pending_selectedcontent_update(select) {
            return;
        }
        let data = v8::BigInt::new_from_u64(scope, select.index() as u64).into();
        let Some(callback) = v8::Function::builder(selectedcontent_update_microtask_callback)
            .data(data)
            .build(scope)
        else {
            let _ = unsafe { &mut *host_ptr }.take_pending_selectedcontent_update(select);
            return;
        };
        scope.enqueue_microtask(callback);
    }

    pub(super) fn queue_selectedcontent_updates_after_option_owner_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        option_owner_selections: &[OptionOwnerSelection],
    ) {
        for &OptionOwnerSelection {
            option,
            select,
            was_selected,
        } in option_owner_selections
        {
            if self.dom_host.option_nearest_ancestor_select(option) != Some(select)
                && (was_selected
                    || self.is_multiple_select(select)
                    || !self
                        .dom_host
                        .select_selected_option_elements(select)
                        .is_empty())
            {
                self.queue_selectedcontent_update_microtask(scope, host_ptr, select);
            }
        }
    }

    pub(super) fn option_owner_selections_in_subtrees(
        &self,
        roots: &[DomHandle],
    ) -> Vec<OptionOwnerSelection> {
        let options = roots.iter().flat_map(|root| {
            self.dom_host
                .collect_matching_elements(*root, true, |handle| {
                    self.dom_host.is_html_element_named(handle, "option")
                })
        });
        let mut selected_options = HashMap::new();
        let mut owners = Vec::new();
        for option in options {
            let Some(select) = self.dom_host.option_nearest_ancestor_select(option) else {
                continue;
            };
            if self.is_multiple_select(select) {
                owners.push(OptionOwnerSelection {
                    option,
                    select,
                    was_selected: false,
                });
                continue;
            }
            let selected_option = *selected_options.entry(select).or_insert_with(|| {
                self.dom_host
                    .select_selected_option_elements(select)
                    .first()
                    .copied()
            });
            let was_selected = selected_option == Some(option);
            if was_selected
                || (selected_option.is_none()
                    && self
                        .dom_host
                        .node(select)
                        .and_then(Node::as_element)
                        .is_some_and(|element| element.select_explicit_none()))
            {
                owners.push(OptionOwnerSelection {
                    option,
                    select,
                    was_selected,
                });
            }
        }
        owners
    }

    pub(crate) fn is_multiple_select(&self, select: DomHandle) -> bool {
        self.dom_host
            .node(select)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_select() && element.has_attribute_ns("", "multiple")
            })
    }

    pub(crate) fn rebuild_selectedcontents_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
    ) -> bool {
        let Some(select_element) = self.dom_host.node(select).and_then(Node::as_element) else {
            return false;
        };
        if !select_element.is_html_select() {
            return false;
        }
        let multiple = select_element.has_attribute_ns("", "multiple");
        if multiple && select_element.select_children_parsing() {
            return false;
        }
        let _ = unsafe { &mut *host_ptr }.take_pending_selectedcontent_update(select);

        let targets = self.dom_host.select_selectedcontent_elements(select);
        if targets.is_empty() {
            return false;
        }
        let options = if multiple {
            self.dom_host.select_option_elements(select)
        } else {
            self.dom_host.select_selected_option_elements(select)
        };
        let options = if multiple {
            &options
        } else {
            &options[..options.len().min(1)]
        };
        let mut changed = false;
        for target in targets {
            changed |= self.clone_selected_option_contents_into_selectedcontent(
                scope, host_ptr, target, options, multiple,
            );
        }
        changed
    }

    pub(super) fn sync_multiselect_option_clones(
        &mut self,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
        changed_option: Option<DomHandle>,
    ) -> bool {
        let mut changed = false;
        for selectedcontent in self.dom_host.select_selectedcontent_elements(select) {
            let children = self
                .dom_host
                .child_handles(selectedcontent)
                .collect::<Vec<_>>();
            for child in children {
                let Some(element) = self.dom_host.node(child).and_then(Node::as_element) else {
                    continue;
                };
                let Some(source) = element
                    .source_option()
                    .filter(|&source| changed_option.is_none_or(|option| option == source))
                else {
                    continue;
                };
                let Some(selected) = self
                    .dom_host
                    .node(source)
                    .and_then(Node::as_element)
                    .map(|option| option.selected())
                else {
                    continue;
                };
                if element.selected() == selected {
                    continue;
                }
                let runtime = unsafe { &mut *host_ptr };
                let old_state = runtime.retained_current_element_state(child);
                let dirty = element.selected_dirty();
                if self
                    .dom_host
                    .set_selected_state_with_dirty(child, selected, dirty)
                {
                    runtime.note_element_state_style_activity_with_old_state(
                        child,
                        StyloElementState::CHECKED,
                        old_state,
                    );
                    changed = true;
                }
            }
        }
        changed
    }

    fn clone_selected_option_contents_into_selectedcontent(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        selectedcontent: DomHandle,
        options: &[DomHandle],
        multiple: bool,
    ) -> bool {
        let Some((fragment, sources)) =
            self.dom_host
                .clone_selectedcontent_options(selectedcontent, options, multiple)
        else {
            return false;
        };
        self.initialize_cloned_event_handler_content_attributes(scope, host_ptr, fragment);
        let registry_retargets =
            custom_elements::registry_association_retargets_for_clone(host_ptr, fragment, &sources);
        custom_elements::apply_registry_association_retargets(host_ptr, &registry_retargets);

        // Cloning enqueues upgrades before replace-all enqueues reactions for
        // the removed children. Invoke them after both trees are in place.
        custom_elements::enqueue_fragment_upgrade_reactions(scope, host_ptr, fragment);
        self.replace_all_children_appending_to_current_reaction_queue(
            scope,
            host_ptr,
            selectedcontent,
            Some(fragment),
        )
    }
}
