use super::super::PageScriptHost;

#[derive(Clone, Copy)]
enum ChildDocumentInteractiveScriptDisposition {
    QueueOwnerWork,
    TakeReadyClassicOnCurrentStack,
}
use crate::{
    context_bootstrap::{
        PageSwapNavigation, dispatch_beforeunload_for_runtime_owner,
        dispatch_pagehide_for_runtime_owner, dispatch_pageswap_for_runtime_owner,
        navigation_unload_event_active, replace_navigation_unload_event_active,
    },
    detached_event_target::dispatch_detached_simple_event,
    document_runtime::{DocumentLifecycleTiming, DomHandle},
    dom::native::DocumentReadyState,
    frame_owner_model::{
        FrameDocumentCompleteLifecycleAction, FrameDocumentDescendantLoadCompletion,
        FrameDocumentInteractiveLifecycleAction, FrameDocumentLifecycleAction,
        FrameDocumentLifecycleTaskEffect, FrameDocumentLoadDeliveryTask,
        FrameDocumentNavigationLoadBinding, FrameDocumentOwner, FrameDocumentTaskOwner,
        FrameDocumentUnloadLifecycleAction, FrameRealmId,
    },
    native_bridge::document::DETACHED_STATE_SLOT,
    util::{context_host_ptr_from_global_bridge, get_private_object, v8_string, v8str},
};

#[derive(Clone, Copy, Debug, Default)]
struct ChildDocumentCompleteBlockers {
    lifecycle_delay: bool,
    incomplete_descendant: bool,
}

struct ChildDocumentInteractiveApplication {
    synchronous_work:
        Option<crate::document_script_scheduler::FrameDocumentClassicScriptSchedulerWork>,
    event_dispatched: bool,
}

impl ChildDocumentInteractiveApplication {
    fn task_effect(&self) -> FrameDocumentLifecycleTaskEffect {
        if self.event_dispatched {
            FrameDocumentLifecycleTaskEffect::EventDispatched
        } else {
            FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent
        }
    }
}

impl ChildDocumentCompleteBlockers {
    fn any(self) -> bool {
        self.lifecycle_delay || self.incomplete_descendant
    }
}

impl PageScriptHost {
    fn route_child_document_lifecycle_action(
        &self,
        action: FrameDocumentLifecycleAction,
        realm_id: FrameRealmId,
    ) -> bool {
        if !matches!(action, FrameDocumentLifecycleAction::Interactive(_)) {
            return self
                .page_task_capabilities
                .get()
                .expect("a child Document must retain its Page task capabilities")
                .dom_manipulation()
                .send_child_document_lifecycle(
                    crate::page_task_queue::RendererPageChildDocumentLifecycleTarget::new(
                        action, realm_id,
                    ),
                )
                .is_ok();
        }
        self.page_child_frame_task_sender()
            .send_interactive_lifecycle(
                crate::page_task_queue::RendererPageChildDocumentLifecycleTarget::new(
                    action, realm_id,
                ),
            )
            .is_ok()
    }

    pub(in crate::native_bridge::context_host) fn queue_child_parser_after_stylesheet_change(
        &mut self,
        document_owner: FrameDocumentOwner,
    ) {
        if self.child_document_has_script_blocking_stylesheets(document_owner) {
            return;
        }
        let Some((child_handle, owner)) = self
            .frame_owner_store
            .current_child_document_task_target(document_owner)
        else {
            return;
        };
        if self.child_parser_stylesheet_pause_is_ready(document_owner) {
            // Continuing the tokenizer may run author code. Leave the DOM mutation
            // stack before entering the parser again.
            if let Some(realm) =
                self.request_child_frame_realm_materialization_for_owner(child_handle, owner)
            {
                self.route_child_document_lifecycle_action(
                    FrameDocumentLifecycleAction::ResumeParserAfterStylesheet {
                        child_handle,
                        owner,
                    },
                    realm.realm_id(),
                );
            }
        } else {
            self.admit_runnable_child_document_script_tasks();
            if !self.child_parser_blocking_classic_is_queued(owner)
                && !self.queue_current_child_parser_blocking_script_if_ready(child_handle)
                && !self.queue_next_child_parser_deferred_script_if_ready(child_handle, owner)
                && !self.queue_child_document_domcontentloaded_if_ready(child_handle, owner)
            {
                self.queue_child_document_complete_lifecycle_if_ready(child_handle);
            }
        }
    }

    pub(crate) fn accept_child_modulepreload_terminal_event(
        &self,
        work: crate::frame_owner_model::FrameDocumentModulepreloadTerminalWork,
    ) -> Option<crate::frame_owner_model::FrameDocumentModulepreloadEventAction> {
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(work.client().child_handle(), work.owner())
        {
            tracing::debug!(
                owner = ?work.owner(),
                realm_id = ?work.realm_id(),
                link_handle = ?work.link_handle(),
                successful = work.successful(),
                "dropping stale child modulepreload terminal before event acceptance"
            );
            return None;
        }
        tracing::debug!(
            owner = ?work.owner(),
            realm_id = ?work.realm_id(),
            link_handle = ?work.link_handle(),
            successful = work.successful(),
            "accepted child modulepreload terminal as a non-load-delaying event action"
        );
        Some(work.into_event_action())
    }

    fn queue_current_child_document_image_load_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) {
        let Some(snapshot) = self
            .frame_owner_current_child_snapshot(child_handle)
            .filter(|snapshot| {
                snapshot.scheduler_lane_id == owner.scheduler_lane_id
                    && snapshot.local_window_id == owner.local_window_id
                    && snapshot.document_id == owner.document_id
            })
        else {
            return;
        };
        self.queue_document_svg_use_loads(scope, snapshot.document_handle);
        let image_handles = self
            .dom_host()
            .dom()
            .nodes()
            .map(crate::dom::native::Node::id)
            .filter(|handle| {
                self.dom_host().owner_document_handle(*handle) == Some(snapshot.document_handle)
                    && self
                        .dom_host()
                        .node(*handle)
                        .and_then(crate::dom::native::Node::as_element)
                        .is_some_and(|element| {
                            element.is_image_resource_element()
                                || (element.is_html_input()
                                    && element.input_type().as_ref() == "image")
                        })
                    && !self.dom_host().is_svg_use_instance_member(*handle)
            })
            .collect::<Vec<_>>();
        let host_ptr = self as *mut PageScriptHost;
        for image_handle in image_handles {
            if self.dom_host().is_html_element_named(image_handle, "input") {
                crate::network_host::update_input_image(
                    scope,
                    host_ptr,
                    image_handle,
                    false,
                    crate::types::SubresourceRequestInitiatorType::Parser,
                );
                continue;
            }
            crate::native_bridge::element::queue_image_load_event_if_needed_with_initiator(
                scope,
                host_ptr,
                image_handle,
                crate::types::SubresourceRequestInitiatorType::Parser,
            );
        }
    }

    fn queue_current_child_document_media_loads(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) {
        let Some(snapshot) = self
            .frame_owner_current_child_snapshot(child_handle)
            .filter(|snapshot| {
                snapshot.scheduler_lane_id == owner.scheduler_lane_id
                    && snapshot.local_window_id == owner.local_window_id
                    && snapshot.document_id == owner.document_id
            })
        else {
            return;
        };
        let handles = self
            .dom_host()
            .dom()
            .nodes()
            .map(crate::dom::native::Node::id)
            .filter(|handle| {
                self.dom_host().is_connected(*handle)
                    && self.dom_host().owner_document_handle(*handle)
                        == Some(snapshot.document_handle)
                    && !self.dom_host().is_svg_use_instance_member(*handle)
            })
            .collect::<Vec<_>>();
        let host_ptr = self as *mut PageScriptHost;
        for handle in handles {
            let Some(element) = self
                .dom_host()
                .node(handle)
                .and_then(crate::dom::native::Node::as_element)
            else {
                continue;
            };
            if element.is_html_element("audio") || element.is_html_element("video") {
                crate::native_bridge::element::queue_media_load_if_needed(scope, host_ptr, handle);
            } else if element.is_html_element("track") {
                crate::native_bridge::element::queue_default_text_track_mode_if_needed(
                    scope, host_ptr, handle,
                );
                crate::native_bridge::element::queue_text_track_load_if_needed(
                    scope, host_ptr, handle,
                );
            }
        }
    }

    pub(crate) fn queue_child_document_interactive_lifecycle_action(
        &mut self,
        action: FrameDocumentInteractiveLifecycleAction,
    ) -> bool {
        let Some(realm_request) = self.request_child_frame_realm_materialization_for_owner(
            action.child_handle(),
            action.owner(),
        ) else {
            return false;
        };
        self.route_child_document_lifecycle_action(action.into(), realm_request.realm_id())
    }

    /// Parser stop changes readiness synchronously. Only an unmaterialized
    /// child realm needs an owner continuation before it can dispatch events.
    pub(crate) fn finish_child_document_parser_stop(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentInteractiveLifecycleAction,
    ) -> FrameDocumentLifecycleTaskEffect {
        if !self.child_document_lifecycle_action_is_current(action.into()) {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        }
        let dispatch_scope = super::super::OwnerDispatchScope::Child(action.child_handle());
        let execution_owner = crate::native_bridge::WindowExecutionContextOwner::Frame(
            action.owner().local_window_id,
        );
        let Some((_, context)) =
            self.window_execution_context(scope, execution_owner, dispatch_scope)
        else {
            return if self.queue_child_document_interactive_lifecycle_action(action) {
                FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent
            } else {
                FrameDocumentLifecycleTaskEffect::NotApplied
            };
        };
        let context = v8::Global::new(scope, context);
        let context = v8::Local::new(scope, &context);
        let child_scope = &mut v8::ContextScope::new(scope, context);
        self.run_child_document_lifecycle_action(child_scope, action.into())
    }

    pub(crate) fn queue_child_document_domcontentloaded_if_ready(
        &mut self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, owner)
        {
            return false;
        }
        let Some(realm_request) =
            self.request_child_frame_realm_materialization_for_owner(child_handle, owner)
        else {
            return false;
        };
        let Some(action) = self
            .frame_owner_store
            .prepare_current_child_document_domcontentloaded_transition(child_handle, owner)
        else {
            return false;
        };
        self.route_child_document_lifecycle_action(action.into(), realm_request.realm_id())
    }

    pub(crate) fn queue_child_document_domcontentloaded_if_ready_for_document_realm(
        &mut self,
        owner: FrameDocumentTaskOwner,
        realm_id: FrameRealmId,
    ) -> bool {
        let Some(snapshot) = self
            .frame_owner_store
            .current_child_owner_snapshot_for_realm(realm_id)
        else {
            return false;
        };
        if FrameDocumentTaskOwner::new(
            snapshot.scheduler_lane_id,
            snapshot.local_window_id,
            snapshot.document_id,
        ) != owner
        {
            return false;
        }
        self.queue_child_document_domcontentloaded_if_ready(snapshot.owner_handle, owner)
    }

    pub(crate) fn queue_child_document_complete_lifecycle_if_ready(
        &mut self,
        child_handle: DomHandle,
    ) -> bool {
        let Some(owner) = self
            .frame_owner_store
            .current_child_document_task_owner(child_handle)
        else {
            return false;
        };
        self.queue_child_document_complete_lifecycle_if_ready_for_owner(child_handle, owner)
    }

    pub(crate) fn queue_child_document_complete_lifecycle_if_ready_for_document_realm(
        &mut self,
        owner: crate::frame_owner_model::FrameDocumentOwner,
        realm_id: FrameRealmId,
    ) -> bool {
        let Some(snapshot) = self
            .frame_owner_store
            .current_child_owner_snapshot_for_realm(realm_id)
        else {
            return false;
        };
        let task_owner = FrameDocumentTaskOwner::new(
            snapshot.scheduler_lane_id,
            snapshot.local_window_id,
            snapshot.document_id,
        );
        if task_owner.document_owner() != owner {
            return false;
        }
        self.queue_child_document_complete_lifecycle_if_ready_for_owner(
            snapshot.owner_handle,
            task_owner,
        )
    }

    pub(crate) fn queue_child_document_complete_lifecycle_if_ready_for_owner(
        &mut self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, owner)
        {
            return false;
        }
        let blockers = self.child_document_complete_blockers(child_handle, owner);
        if blockers.any() {
            tracing::debug!(
                ?child_handle,
                ?owner,
                lifecycle_delay = blockers.lifecycle_delay,
                incomplete_descendant = blockers.incomplete_descendant,
                "child document complete transition remains blocked"
            );
            return false;
        }
        if self
            .frame_owner_store
            .current_child_document_load_delivery_is_ready(child_handle, owner)
        {
            return self.queue_ready_child_host_load_task(FrameDocumentLoadDeliveryTask {
                child_handle,
                owner,
            });
        }
        let Some(realm_request) =
            self.request_child_frame_realm_materialization_for_owner(child_handle, owner)
        else {
            return false;
        };
        let Some(action) = self
            .frame_owner_store
            .prepare_current_child_document_complete_transition(child_handle, owner)
        else {
            return false;
        };
        if !self.route_child_document_lifecycle_action(action.into(), realm_request.realm_id()) {
            let _ = self
                .frame_owner_store
                .cancel_current_child_document_complete_transition(action);
            return false;
        }
        tracing::debug!(
            ?child_handle,
            ?owner,
            "queued document-owned child complete transition"
        );
        true
    }

    pub(in crate::native_bridge::context_host) fn note_child_frame_load_started_for_parent(
        &mut self,
        child_handle: DomHandle,
    ) {
        self.note_lightweight_popup_child_frame_load_started(child_handle);
        let released_parent = self
            .frame_owner_store
            .begin_child_frame_parent_document_load(child_handle);
        if let Some(completion) = released_parent {
            self.reconcile_parent_lifecycle_after_descendant_completion(completion);
        }
        tracing::debug!(
            ?child_handle,
            "processed child frame load start at its parent document lifecycle boundary"
        );
    }

    pub(in crate::native_bridge::context_host) fn replace_child_navigation_load(
        &mut self,
        child_handle: DomHandle,
    ) -> Option<FrameDocumentNavigationLoadBinding> {
        let navigation = self
            .frame_owner_store
            .replace_current_child_navigation_load(child_handle)?;
        crate::context_bootstrap::web_mcp::cancel_child_navigation(self, child_handle);
        tracing::debug!(
            ?child_handle,
            owner = ?navigation.owner(),
            navigation_id = ?navigation.navigation_id(),
            document_load_delay_token = ?navigation.document_load_delay_token(),
            "accepted child navigation lifecycle binding"
        );
        Some(navigation)
    }

    pub(in crate::native_bridge::context_host) fn ensure_child_navigation_load(
        &mut self,
        child_handle: DomHandle,
    ) -> Option<FrameDocumentNavigationLoadBinding> {
        let navigation = self
            .frame_owner_store
            .ensure_current_child_navigation_load(child_handle)?;
        Some(navigation)
    }

    pub(crate) fn current_child_navigation_load(
        &self,
        child_handle: DomHandle,
    ) -> Option<FrameDocumentNavigationLoadBinding> {
        self.frame_owner_store
            .current_child_navigation_load(child_handle)
    }

    pub(in crate::native_bridge::context_host) fn rebind_active_child_frame_load_to_parent(
        &mut self,
        child_handle: DomHandle,
    ) {
        self.note_lightweight_popup_child_frame_load_started(child_handle);
        let released_parent = self
            .frame_owner_store
            .rebind_active_child_frame_parent_document_load(child_handle);
        if let Some(completion) = released_parent {
            self.reconcile_parent_lifecycle_after_descendant_completion(completion);
        }
    }

    pub(in crate::native_bridge::context_host) fn finish_child_frame_navigation_without_load_dispatch(
        &mut self,
        child_handle: DomHandle,
        expected: FrameDocumentNavigationLoadBinding,
    ) -> bool {
        let Some(owner) = self
            .frame_owner_store
            .settle_current_child_navigation_load(child_handle, expected)
        else {
            tracing::debug!(
                ?child_handle,
                ?expected,
                "ignored stale child navigation finish"
            );
            return false;
        };
        crate::context_bootstrap::web_mcp::cancel_child_navigation(self, child_handle);
        tracing::debug!(
            ?child_handle,
            ?owner,
            navigation_id = ?expected.navigation_id(),
            document_load_delay_token = ?expected.document_load_delay_token(),
            "settled child navigation without load dispatch"
        );
        self.finish_child_frame_parent_load(child_handle);
        true
    }

    pub(in crate::native_bridge::context_host) fn finish_child_frame_without_current_document_load_dispatch(
        &mut self,
        child_handle: DomHandle,
    ) {
        debug_assert!(
            self.frame_owner_store
                .current_child_document_task_owner(child_handle)
                .is_none()
        );
        self.finish_child_frame_parent_load(child_handle);
    }

    fn finish_child_frame_parent_load(&mut self, child_handle: DomHandle) {
        self.note_lightweight_popup_child_frame_load_finished(child_handle);
        let released_parent = self
            .frame_owner_store
            .cancel_child_frame_parent_document_load(child_handle);
        if let Some(completion) = released_parent {
            self.reconcile_parent_lifecycle_after_descendant_completion(completion);
        }
    }

    pub(crate) fn stop_current_child_document_loading(
        &mut self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        let Some(ready_state_changed) = self
            .frame_owner_store
            .stop_current_child_document_loading(child_handle, owner)
        else {
            return false;
        };
        if !self.abort_child_document_parser_for_navigation(child_handle) {
            self.cancel_child_document_script_work_for_owner(child_handle, owner);
        }
        let stylesheet_resource_scope =
            self.document_resource_loader_for_owner(owner)
                .map(|loader| {
                    loader
                        .cancel_loads_of_kind(crate::network::loads::ResourceLoadKind::Stylesheet);
                    loader.identity().value()
                });
        self.cancel_document_visual_subresource_fetches(owner);
        if let Some(document) = self.child_browsing_context_document_handle(child_handle) {
            unsafe { &mut *self.document_runtime }
                .retire_document_stylesheets(document, stylesheet_resource_scope);
            self.clear_document_render_blockers(document);
        }
        if self.current_child_navigation_load(child_handle).is_none() {
            self.finish_child_frame_parent_load(child_handle);
        }
        ready_state_changed
    }

    pub(crate) fn dispatch_stopped_child_document_readiness(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) {
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, owner)
        {
            return;
        }
        if let Some(document) =
            self.existing_child_browsing_context_document_wrapper(scope, child_handle)
        {
            dispatch_child_document_readiness_event(scope, document, DocumentReadyState::Complete);
        } else if let Some(document) = self.child_browsing_context_document_handle(child_handle) {
            self.set_dom_document_ready_state_for_handle(document, DocumentReadyState::Complete);
        }
    }

    pub(in crate::native_bridge::context_host) fn settle_child_navigation_load(
        &mut self,
        child_handle: DomHandle,
        expected: FrameDocumentNavigationLoadBinding,
        queue_document_complete: bool,
    ) -> bool {
        let Some(owner) = self
            .frame_owner_store
            .settle_current_child_navigation_load(child_handle, expected)
        else {
            tracing::debug!(
                ?child_handle,
                ?expected,
                "ignored stale child navigation terminal"
            );
            return false;
        };
        if queue_document_complete {
            let _ = self
                .queue_child_document_complete_lifecycle_if_ready_for_owner(child_handle, owner);
        }
        true
    }

    pub(in crate::native_bridge::context_host) fn detach_child_frame_owner_and_wake_parent(
        &mut self,
        child_handle: DomHandle,
    ) {
        self.note_lightweight_popup_child_frame_load_finished(child_handle);
        let released_parent = self.frame_owner_store.detach_child_frame(child_handle);
        if let Some(completion) = released_parent {
            self.reconcile_parent_lifecycle_after_descendant_completion(completion);
        }
    }

    pub(in crate::native_bridge::context_host) fn apply_pending_parent_descendant_completions(
        &mut self,
    ) {
        for completion in self
            .frame_owner_store
            .take_pending_parent_document_descendant_completions()
        {
            self.reconcile_parent_lifecycle_after_descendant_completion(completion);
        }
    }

    pub(in crate::native_bridge::context_host) fn reconcile_parent_lifecycle_after_descendant_completion(
        &mut self,
        completion: FrameDocumentDescendantLoadCompletion,
    ) {
        tracing::debug!(
            parent_child_handle = ?completion.parent_child_handle,
            parent_owner = ?completion.parent_owner,
            child_frame_id = ?completion.child_frame_id,
            "released exact child document descendant load"
        );
        let _ = self.queue_child_document_complete_lifecycle_if_ready_for_owner(
            completion.parent_child_handle,
            completion.parent_owner,
        );
    }

    fn child_document_complete_blockers(
        &self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> ChildDocumentCompleteBlockers {
        ChildDocumentCompleteBlockers {
            lifecycle_delay: self
                .frame_owner_store
                .current_child_document_has_load_delay_tokens(child_handle, owner)
                .unwrap_or(true),
            incomplete_descendant: self
                .frame_owner_store
                .current_child_document_has_incomplete_descendants(child_handle, owner)
                .unwrap_or(true),
        }
    }

    pub(crate) fn child_document_lifecycle_action_is_current(
        &self,
        action: FrameDocumentLifecycleAction,
    ) -> bool {
        self.frame_owner_store
            .current_child_document_lifecycle_action_is_pending(action)
            && match action {
                FrameDocumentLifecycleAction::ResumeParserAfterStylesheet { owner, .. } => {
                    self.child_parser_stylesheet_pause_is_ready(owner.document_owner())
                }
                _ => true,
            }
    }

    pub(crate) fn current_child_document_lifecycle_target(
        &self,
        expected: crate::page_task_queue::RendererPageChildDocumentLifecycleTarget,
    ) -> Option<crate::page_task_queue::RendererPageChildDocumentLifecycleTarget> {
        let action = expected.action();
        if !self.child_document_lifecycle_action_is_current(action)
            || self
                .frame_owner_store
                .current_materialized_realm_id_for_document_task_owner(action.owner())
                != Some(expected.realm_id())
        {
            return None;
        }
        Some(expected)
    }

    pub(crate) fn run_child_document_lifecycle_action(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentLifecycleAction,
    ) -> FrameDocumentLifecycleTaskEffect {
        if !self.child_document_lifecycle_action_is_current(action) {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        }
        match action {
            FrameDocumentLifecycleAction::ResumeParserAfterStylesheet {
                child_handle,
                owner,
            } => {
                if self.resume_child_parser_after_stylesheet_release(
                    scope,
                    child_handle,
                    owner.document_owner(),
                ) {
                    FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent
                } else {
                    FrameDocumentLifecycleTaskEffect::NotApplied
                }
            }
            FrameDocumentLifecycleAction::Interactive(action) => {
                self.run_child_document_interactive_lifecycle_action(scope, action)
            }
            FrameDocumentLifecycleAction::DomContentLoaded(action) => {
                self.run_child_document_domcontentloaded_lifecycle_action(scope, action)
            }
            FrameDocumentLifecycleAction::Complete(action) => {
                self.run_child_document_complete_lifecycle_action(scope, action)
            }
        }
    }

    fn run_child_document_interactive_lifecycle_action(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentInteractiveLifecycleAction,
    ) -> FrameDocumentLifecycleTaskEffect {
        let Some(application) = self.apply_child_document_interactive_lifecycle_action(
            scope,
            action,
            ChildDocumentInteractiveScriptDisposition::QueueOwnerWork,
        ) else {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        };
        debug_assert!(
            application.synchronous_work.is_none(),
            "normal child lifecycle turns must queue parser-deferred script work"
        );
        application.task_effect()
    }

    pub(in crate::native_bridge::context_host) fn apply_child_document_interactive_for_script_created_parser_close(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentInteractiveLifecycleAction,
    ) -> Option<crate::document_script_scheduler::FrameDocumentClassicScriptSchedulerWork> {
        self.apply_child_document_interactive_lifecycle_action(
            scope,
            action,
            ChildDocumentInteractiveScriptDisposition::TakeReadyClassicOnCurrentStack,
        )
        .and_then(|application| application.synchronous_work)
    }

    fn apply_child_document_interactive_lifecycle_action(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentInteractiveLifecycleAction,
        script_disposition: ChildDocumentInteractiveScriptDisposition,
    ) -> Option<ChildDocumentInteractiveApplication> {
        let child_handle = action.child_handle();
        let document_handle = self.child_browsing_context_document_handle(child_handle);
        if !self
            .frame_owner_store
            .apply_current_child_document_interactive_transition(action)
        {
            return None;
        }

        let event_dispatched = if let Some(document) =
            self.child_browsing_context_document_wrapper(scope, child_handle)
        {
            dispatch_child_document_readiness_event(
                scope,
                document,
                DocumentReadyState::Interactive,
            );
            true
        } else if let Some(document_handle) = document_handle {
            let _ = self.set_dom_document_ready_state_for_handle(
                document_handle,
                DocumentReadyState::Interactive,
            );
            false
        } else {
            false
        };

        if self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, action.owner())
        {
            self.queue_current_child_document_image_load_events(
                scope,
                child_handle,
                action.owner(),
            );
            self.queue_current_child_document_media_loads(scope, child_handle, action.owner());
            let synchronous_work = match script_disposition {
                ChildDocumentInteractiveScriptDisposition::QueueOwnerWork => None,
                ChildDocumentInteractiveScriptDisposition::TakeReadyClassicOnCurrentStack => self
                    .frame_parser_deferred_script_order
                    .pending_head(action.owner().document_owner())
                    .and_then(|head| {
                        self.take_child_parser_deferred_classic_work_if_ready(
                            child_handle,
                            action.owner(),
                            head,
                        )
                    }),
            };
            let queued_document_script_ready = synchronous_work.is_some()
                || self
                    .queue_next_child_parser_deferred_script_if_ready(child_handle, action.owner());
            if !queued_document_script_ready {
                self.queue_child_document_domcontentloaded_if_ready(child_handle, action.owner());
            }
            return Some(ChildDocumentInteractiveApplication {
                synchronous_work,
                event_dispatched,
            });
        }
        Some(ChildDocumentInteractiveApplication {
            synchronous_work: None,
            event_dispatched,
        })
    }

    fn run_child_document_domcontentloaded_lifecycle_action(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: crate::frame_owner_model::FrameDocumentDomContentLoadedLifecycleAction,
    ) -> FrameDocumentLifecycleTaskEffect {
        let child_handle = action.child_handle();
        if !self
            .frame_owner_store
            .apply_current_child_document_domcontentloaded_transition(action)
        {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        }
        if let Some(document) = self
            .child_browsing_context_document_handles
            .get(&child_handle)
            .copied()
        {
            crate::context_bootstrap::web_mcp::complete_navigation(
                self,
                document,
                crate::native_bridge::WindowDocumentOwner::Frame(action.owner()),
            );
        }
        self.record_child_document_lifecycle_timing(
            scope,
            child_handle,
            action.owner(),
            DocumentLifecycleTiming::DomContentLoadedStart,
        );
        let event_dispatched = self
            .child_browsing_context_document_wrapper(scope, child_handle)
            .is_some_and(|document| {
                self.dispatch_child_document_event_for_owner(
                    scope,
                    child_handle,
                    action.owner(),
                    document,
                    "DOMContentLoaded",
                    true,
                    false,
                )
            });
        self.record_child_document_lifecycle_timing(
            scope,
            child_handle,
            action.owner(),
            DocumentLifecycleTiming::DomContentLoadedEnd,
        );
        self.enable_service_worker_client_message_queue_for_document(
            super::super::OwnerDispatchScope::Child(child_handle),
            crate::native_bridge::WindowDocumentOwner::Frame(action.owner()),
        );
        if self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, action.owner())
        {
            self.queue_document_reveal_for_dispatch_scope(super::super::OwnerDispatchScope::Child(
                child_handle,
            ));
            let _ = self.queue_child_document_complete_lifecycle_if_ready_for_owner(
                child_handle,
                action.owner(),
            );
        }
        if event_dispatched {
            FrameDocumentLifecycleTaskEffect::EventDispatched
        } else {
            FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent
        }
    }

    fn run_child_document_complete_lifecycle_action(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        action: FrameDocumentCompleteLifecycleAction,
    ) -> FrameDocumentLifecycleTaskEffect {
        let child_handle = action.child_handle();
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, action.owner())
        {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        }
        let blockers = self.child_document_complete_blockers(child_handle, action.owner());
        if blockers.any() {
            let canceled = self
                .frame_owner_store
                .cancel_current_child_document_complete_transition(action);
            tracing::debug!(
                ?child_handle,
                owner = ?action.owner(),
                ?blockers,
                canceled,
                "canceled child complete transition after readiness changed before its lifecycle turn"
            );
            return FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent;
        }
        if !self
            .frame_owner_store
            .apply_current_child_document_complete_transition(action)
        {
            return FrameDocumentLifecycleTaskEffect::NotApplied;
        }
        tracing::debug!(
            ?child_handle,
            owner = ?action.owner(),
            "applied document-owned child complete transition"
        );
        let event_dispatched = if let Some(document) =
            self.child_browsing_context_document_wrapper(scope, child_handle)
        {
            dispatch_child_document_readiness_event(scope, document, DocumentReadyState::Complete);
            true
        } else if let Some(document_handle) =
            self.child_browsing_context_document_handle(child_handle)
        {
            let _ = self.set_dom_document_ready_state_for_handle(
                document_handle,
                DocumentReadyState::Complete,
            );
            false
        } else {
            false
        };
        if self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, action.owner())
        {
            let _ = self.queue_child_document_complete_lifecycle_if_ready_for_owner(
                child_handle,
                action.owner(),
            );
        }
        if event_dispatched {
            FrameDocumentLifecycleTaskEffect::EventDispatched
        } else {
            FrameDocumentLifecycleTaskEffect::ConsumedWithoutEvent
        }
    }

    pub(crate) fn dispatch_child_document_tree_beforeunload_for_traversal(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        self.dispatch_child_document_tree_beforeunload(scope, handle, None);
    }

    pub(crate) fn check_child_navigation_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_load: FrameDocumentNavigationLoadBinding,
    ) -> bool {
        self.check_child_navigation_beforeunload_with_start(scope, handle, navigation_load, None)
    }

    pub(in crate::native_bridge::context_host) fn check_child_navigation_beforeunload_with_start(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_load: FrameDocumentNavigationLoadBinding,
        navigation_start: Option<&mut (std::time::Instant, std::time::SystemTime)>,
    ) -> bool {
        if !self
            .frame_owner_store
            .claim_current_child_navigation_beforeunload(handle, navigation_load)
        {
            return self.current_child_navigation_load(handle) == Some(navigation_load)
                && self
                    .frame_owner_store
                    .child_document_task_owner_is_current(handle, navigation_load.owner());
        }
        let needs_beforeunload = self
            .child_document_unload_tree_snapshot(handle)
            .iter()
            .any(|(handle, _, _)| self.child_window_needs_beforeunload_check(*handle));
        let is_current =
            self.dispatch_child_document_tree_beforeunload(scope, handle, Some(navigation_load));
        if is_current && needs_beforeunload {
            // The queued attempt precedes the retiring tree's handlers. Its
            // new Document's time origin must follow that check. With no
            // handlers, retain the attempt's original queueing time.
            let start = (std::time::Instant::now(), std::time::SystemTime::now());
            if let Some(navigation_start) = navigation_start {
                *navigation_start = start;
            }
            // Location and Navigation API calls can check synchronously,
            // before the deferred commit takes this request out of the queue.
            if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
                entry.set_pending_navigation_start(start);
            }
        }
        is_current
    }

    fn dispatch_child_document_tree_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_load: Option<FrameDocumentNavigationLoadBinding>,
    ) -> bool {
        let Some(document) = self.child_browsing_context_document_handle(handle) else {
            return false;
        };
        let is_current = |host: &Self| {
            navigation_load.is_none_or(|navigation_load| {
                host.current_child_navigation_load(handle) == Some(navigation_load)
                    && host
                        .frame_owner_store
                        .child_document_task_owner_is_current(handle, navigation_load.owner())
            })
        };
        let documents = self.child_document_unload_tree_snapshot(handle);
        self.dispatch_child_documents_beforeunload(scope, documents, Some(document), is_current)
    }

    pub(in crate::native_bridge::context_host) fn dispatch_child_documents_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        documents: Vec<(DomHandle, DomHandle, Option<DomHandle>)>,
        navigation_target: Option<DomHandle>,
        is_current: impl Fn(&Self) -> bool,
    ) -> bool {
        let mut navigation_guards: Vec<(DomHandle, v8::Global<v8::Object>, bool)> = Vec::new();
        let mut _target_unload = None;
        for (handle, document, parent_document) in documents {
            while navigation_guards
                .last()
                .is_some_and(|(document, _, _)| Some(*document) != parent_document)
            {
                let (_, window, previous) = navigation_guards.pop().unwrap();
                let window = v8::Local::new(scope, &window);
                if let Some(context) = window.get_creation_context(scope) {
                    let scope = &mut v8::ContextScope::new(scope, context);
                    replace_navigation_unload_event_active(scope, window, previous);
                }
            }
            if !is_current(self) {
                break;
            }
            if !self.child_browsing_context_is_live(handle)
                || self.child_browsing_context_document_handle(handle) != Some(document)
            {
                continue;
            }
            let Some(window) = self.existing_child_browsing_context_window_wrapper(scope, handle)
            else {
                continue;
            };
            let Some(context) = window.get_creation_context(scope) else {
                continue;
            };
            // The caller may only have cross-origin Location write access.
            // Internal flags and event construction belong to the retiring realm.
            let scope = &mut v8::ContextScope::new(scope, context);
            if navigation_unload_event_active(scope, window) {
                continue;
            }
            // Acquire the target's counter only after admitting its event:
            // the reentry check above also consults native unload counters.
            // Keep this guard through every descendant's callback, without
            // extending intermediate documents' own callback counters.
            if Some(document) == navigation_target {
                _target_unload = Some(self.enter_document_unload(document));
            }
            // Prevent navigation reentry into ancestors while checking their
            // descendants. A target outside this list is protected by the
            // caller. Checking does not retire the document or require Window
            // load to have started.
            let previous = replace_navigation_unload_event_active(scope, window, true);
            navigation_guards.push((document, v8::Global::new(scope, window), previous));
            dispatch_beforeunload_for_runtime_owner(scope, window);
        }
        for (_, window, previous) in navigation_guards.into_iter().rev() {
            let window = v8::Local::new(scope, &window);
            if let Some(context) = window.get_creation_context(scope) {
                let scope = &mut v8::ContextScope::new(scope, context);
                replace_navigation_unload_event_active(scope, window, previous);
            }
        }
        is_current(self)
    }

    pub(in crate::native_bridge::context_host) fn page_swap_navigation_for_child(
        &self,
        handle: DomHandle,
        final_url: &url::Url,
        expose_destination: bool,
    ) -> PageSwapNavigation {
        let activation = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.activation_for_document_commit());
        let destination_origin = expose_destination.then(|| {
            if moli_url::is_about_srcdoc(final_url) {
                self.child_browsing_context_creator_origin(handle)
            } else {
                moli_url::origin_ascii_serialization_with_about_blank_inheritance(
                    final_url,
                    &self.child_browsing_context_creator_origin(handle),
                )
            }
        });
        PageSwapNavigation::for_document(activation, final_url, destination_origin)
    }

    pub(in crate::native_bridge::context_host) fn dispatch_child_browsing_context_unload_lifecycle_if_needed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        page_swap: PageSwapNavigation,
    ) -> bool {
        let documents = self.child_document_unload_tree_snapshot(handle);
        let mut actions = Vec::new();
        // Beforeunload was checked before fetching the replacement. Only a
        // response that commits a new document starts the actual unload.
        for (handle, document, parent_document) in documents {
            if self.child_browsing_context_document_handle(handle) != Some(document) {
                continue;
            }
            if self
                .existing_child_browsing_context_window_wrapper(scope, handle)
                .is_none()
                || self
                    .existing_child_browsing_context_document_wrapper(scope, handle)
                    .is_none()
            {
                continue;
            }
            let Some(action) = self
                .frame_owner_store
                .begin_current_child_document_unload(handle)
            else {
                continue;
            };
            actions.push((document, parent_document, action));
        }
        let mut unload_guards = Vec::new();
        let dispatched = !actions.is_empty();
        for (document, parent_document, action) in actions {
            while unload_guards
                .last()
                .is_some_and(|(document, _)| Some(*document) != parent_document)
            {
                unload_guards.pop();
            }
            if self
                .frame_owner_store
                .child_document_task_owner_is_current(action.child_handle(), action.owner())
            {
                unload_guards.push((document, self.enter_document_unload(document)));
                let swap = (action.child_handle() == handle).then_some(&page_swap);
                Self::dispatch_child_document_unload_action(scope, self, action, swap);
            }
        }
        dispatched
    }

    fn child_document_unload_tree_snapshot(
        &self,
        handle: DomHandle,
    ) -> Vec<(DomHandle, DomHandle, Option<DomHandle>)> {
        let Some(document) = self.child_browsing_context_document_handle(handle) else {
            return Vec::new();
        };
        let mut documents = vec![(
            handle,
            document,
            self.dom_host().owner_document_handle(handle),
        )];
        documents.extend(self.child_document_descendants_unload_snapshot(document));
        documents
    }

    pub(in crate::native_bridge::context_host) fn child_document_descendants_unload_snapshot(
        &self,
        document: DomHandle,
    ) -> Vec<(DomHandle, DomHandle, Option<DomHandle>)> {
        let mut handles = Vec::new();
        self.collect_child_browsing_context_handles_in_document_order_from_document(
            document,
            &mut handles,
        );
        // Snapshot the documents before any unload handler can remove or
        // replace a descendant. A new document must not inherit this unload.
        handles
            .into_iter()
            .filter_map(|handle| {
                self.child_browsing_context_document_handle(handle)
                    .map(|document| {
                        (
                            handle,
                            document,
                            self.dom_host().owner_document_handle(handle),
                        )
                    })
            })
            .collect()
    }

    pub(in crate::native_bridge::context_host) fn dispatch_child_document_tree_unload_without_beforeunload(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        handle: DomHandle,
        cancel_navigation: bool,
    ) {
        let documents = unsafe { &*host_ptr }.child_document_unload_tree_snapshot(handle);
        Self::dispatch_child_documents_unload_without_beforeunload(
            scope,
            host_ptr,
            documents,
            cancel_navigation,
        );
    }

    pub(in crate::native_bridge::context_host) fn dispatch_child_documents_unload_without_beforeunload(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        documents: Vec<(DomHandle, DomHandle, Option<DomHandle>)>,
        cancel_navigation: bool,
    ) {
        // Keep an ancestor's counter active while its descendants unload,
        // and release a completed sibling before entering the next subtree.
        let mut unload_guards = Vec::new();
        for (handle, document, parent_document) in documents {
            while unload_guards
                .last()
                .is_some_and(|(document, _)| Some(*document) != parent_document)
            {
                unload_guards.pop();
            }
            if unsafe { &mut *host_ptr }.child_browsing_context_document_handle(handle)
                == Some(document)
            {
                unload_guards.push((
                    document,
                    unsafe { &mut *host_ptr }.enter_document_unload(document),
                ));
                if cancel_navigation
                    && let Some(window) = unsafe { &mut *host_ptr }
                        .existing_child_browsing_context_window_wrapper(scope, handle)
                {
                    crate::context_bootstrap::inform_about_canceled_navigation_for_window(
                        scope, window,
                        crate::context_bootstrap::NavigationCancellationReason::LocalWindowRetirement,
                    );
                }
                if unsafe { &mut *host_ptr }.child_browsing_context_document_handle(handle)
                    == Some(document)
                {
                    Self::dispatch_child_document_unload_without_beforeunload(
                        scope, host_ptr, handle,
                    );
                }
            }
        }
    }

    /// JavaScript URL replacement and frame removal unload
    /// documents without checking whether unloading is canceled. They still
    /// dispatch the actual unload lifecycle and cancel the old window's timers.
    fn dispatch_child_document_unload_without_beforeunload(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        handle: DomHandle,
    ) {
        if unsafe { &mut *host_ptr }
            .existing_child_browsing_context_window_wrapper(scope, handle)
            .is_none()
            || unsafe { &mut *host_ptr }
                .existing_child_browsing_context_document_wrapper(scope, handle)
                .is_none()
        {
            return;
        }
        let Some(action) = unsafe { &mut *host_ptr }
            .frame_owner_store
            .begin_current_child_document_unload(handle)
        else {
            return;
        };
        Self::dispatch_child_document_unload_action(scope, host_ptr, action, None);
    }

    fn dispatch_child_document_unload_action(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        action: FrameDocumentUnloadLifecycleAction,
        page_swap: Option<&PageSwapNavigation>,
    ) {
        let handle = action.child_handle();
        if !unsafe { &mut *host_ptr }
            .frame_owner_store
            .child_document_task_owner_is_current(handle, action.owner())
        {
            return;
        }
        let Some(window) =
            unsafe { &mut *host_ptr }.existing_child_browsing_context_window_wrapper(scope, handle)
        else {
            return;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return;
        };
        // Frame removal may be initiated by a parent that cannot access the
        // child Window. Run internal lifecycle work in the retiring realm.
        let scope = &mut v8::ContextScope::new(scope, context);
        let Some(document) = unsafe { &mut *host_ptr }
            .existing_child_browsing_context_document_wrapper(scope, handle)
        else {
            return;
        };
        let execution_context_owner = crate::native_bridge::WindowExecutionContextOwner::Frame(
            action.owner().local_window_id,
        );

        let _document_unload = unsafe { &mut *host_ptr }
            .child_browsing_context_document_handle(handle)
            .map(|document| unsafe { &mut *host_ptr }.enter_document_unload(document));
        if let Some(page_swap) = page_swap {
            dispatch_pageswap_for_runtime_owner(scope, window, page_swap);
        }
        if !unsafe { &*host_ptr }
            .frame_owner_store
            .child_document_task_owner_is_current(handle, action.owner())
        {
            unsafe { &mut *host_ptr }.retire_web_audio_in_current_realm(scope);
            return;
        }
        dispatch_pagehide_for_runtime_owner(scope, window);
        if let Some(document_handle) =
            unsafe { &mut *host_ptr }.child_browsing_context_document_handle(handle)
            && unsafe { &mut *host_ptr }
                .frame_owner_store
                .child_document_task_owner_is_current(handle, action.owner())
            && unsafe { &mut *host_ptr }
                .dom_host_mut()
                .set_document_visibility_hidden_for_handle(document_handle, true)
        {
            unsafe { &mut *host_ptr }.dispatch_child_document_event_for_owner(
                scope,
                handle,
                action.owner(),
                document,
                "visibilitychange",
                true,
                false,
            );
        }
        unsafe { &mut *host_ptr }.retire_web_audio_in_current_realm(scope);
        let _ = unsafe { &mut *host_ptr }
            .frame_owner_store
            .finish_current_child_document_unload(action);
        unsafe { &mut *(*host_ptr).document_runtime }
            .cancel_window_execution_context_timers(execution_context_owner);
    }

    pub(crate) fn dispatch_document_open_descendant_frame_unload_lifecycle(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        document_handle: DomHandle,
    ) {
        let _unload = unsafe { &*host_ptr }.enter_document_unload(document_handle);
        let handles = unsafe { &*host_ptr }.child_browsing_context_handles_in_document_order();
        for handle in handles {
            if unsafe { &*host_ptr }
                .dom_host()
                .owner_document_handle(handle)
                != Some(document_handle)
            {
                continue;
            }
            Self::dispatch_child_document_unload_without_beforeunload(scope, host_ptr, handle);
        }
    }
}

pub(in crate::native_bridge::context_host) fn dispatch_child_document_readiness_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    ready_state: DocumentReadyState,
) {
    if set_child_document_ready_state(scope, document, ready_state) {
        let _ = dispatch_detached_simple_event(
            scope,
            document,
            "readystatechange",
            false,
            false,
            false,
        );
    }
}

fn set_child_document_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    ready_state: DocumentReadyState,
) -> bool {
    let backing = crate::native_bridge::node::node_backing_object(scope, document);
    if let Some(state) =
        backing.and_then(|backing| get_private_object(scope, backing, DETACHED_STATE_SLOT))
    {
        if let Some(value) = v8_string(scope, ready_state.as_str()) {
            let key = v8str(scope, "readyState").into();
            if state
                .get(scope, key)
                .is_some_and(|old| old.strict_equals(value.into()))
            {
                return false;
            }
            let changed = state.set(scope, key, value.into()) == Some(true);
            if changed
                && ready_state == DocumentReadyState::Complete
                && let Ok((host, handle)) =
                    crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                        scope, document,
                    )
            {
                unsafe { &mut *host }.seed_css_transition_styles(handle);
            }
            return changed;
        }
        return false;
    }
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Ok((object_host_ptr, document_handle)) =
            crate::native_bridge::node::node_runtime_and_handle_from_object(scope, document)
        && object_host_ptr == host_ptr
    {
        return unsafe { &mut *host_ptr }
            .set_dom_document_ready_state_for_handle(document_handle, ready_state);
    }
    false
}
