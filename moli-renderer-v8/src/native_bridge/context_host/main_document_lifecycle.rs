use super::PageScriptHost;
use crate::frame_owner_model::{
    DocumentLinkEventOwner, DocumentLoadDelaySettlement, DocumentLoadDelayTokenId,
    FrameDocumentTaskOwner, MainDocumentCompleteLifecycleAction, MainDocumentCompletionCheck,
    MainDocumentDomContentLoadedLifecycleAction, MainDocumentImageLoadDelayBinding,
    MainDocumentInteractiveLifecycleAction, MainDocumentLoadCompletionState,
    MainDocumentMediaLoadDelayBinding, MainDocumentScriptLoadDelayKind,
    MainDocumentScriptLoadDelayLease, MainDocumentScriptLoadDelayRelease,
    MainDocumentStyleLoadEventBinding,
};
use crate::{
    document_runtime::{
        ConnectedStyleLoadEventAdmission, ConnectedStyleLoadEventPlan, DocumentRuntime,
    },
    host::{
        CommittedInlineClassicScript, PreparedRuntimeScriptStartCommit, RuntimeScriptAdmission,
        RuntimeScriptAdmissionPayload, RuntimeScriptStartPlan,
    },
};

impl PageScriptHost {
    pub(crate) fn dispatch_main_document_tree_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        self.dispatch_main_document_tree_beforeunload_with_close(scope, false)
    }

    pub(crate) fn dispatch_main_document_tree_beforeunload_for_close(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        self.dispatch_main_document_tree_beforeunload_with_close(scope, true)
    }

    fn dispatch_main_document_tree_beforeunload_with_close(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        closing: bool,
    ) -> bool {
        let Some(owner) = self.current_main_document_task_owner() else {
            return false;
        };
        let Some(context) = self.page_default_context(scope) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let window = context.global(scope);
        if !closing && crate::context_bootstrap::navigation_unload_event_active(scope, window) {
            return false;
        }
        let was_closed = self.browsing_context_is_closed();
        let is_current = |host: &Self| {
            host.main_document_task_owner_is_current(owner)
                && host.browsing_context_is_closed() == was_closed
        };
        let descendants = self.child_document_descendants_unload_snapshot(self.document_handle());
        // Keep the navigation target protected while checking its descendants:
        // a descendant's beforeunload must not erase the target with open/write.
        // Intermediate Documents only receive their own event's write guard.
        // Checking beforeunload does not retire any Document.
        let _unload = self.enter_document_unload(self.document_handle());
        let previous =
            crate::context_bootstrap::replace_navigation_unload_event_active(scope, window, true);
        crate::context_bootstrap::dispatch_beforeunload_for_runtime_owner(scope, window);
        self.dispatch_child_documents_beforeunload(scope, descendants, None, is_current);
        crate::context_bootstrap::replace_navigation_unload_event_active(scope, window, previous);
        is_current(self)
    }

    pub(crate) fn main_document_unload_has_started(&self) -> bool {
        self.frame_owner_store
            .current_main_document_unload_has_started()
    }

    pub(crate) fn dispatch_main_document_unload_for_navigation_commit(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        page_swap: Option<&crate::context_bootstrap::PageSwapNavigation>,
    ) {
        let Some(owner) = unsafe { &mut *host_ptr }
            .frame_owner_store
            .begin_current_main_document_unload()
        else {
            return;
        };
        let document = unsafe { &*host_ptr }.document_handle();
        let descendants =
            unsafe { &*host_ptr }.child_document_descendants_unload_snapshot(document);
        let window = scope.get_current_context().global(scope);
        // Preserve the outgoing Document's effective policy before pagehide and
        // unload run. Browser-owned navigations resolve their history from this
        // published record, including changes made while the response was pending.
        crate::context_bootstrap::publish_top_level_navigation_history(scope, window);
        // Claim the exact Document before author code runs, and keep the root's
        // destructive-write guard active while descendant handlers execute.
        let _unload = unsafe { &*host_ptr }.enter_document_unload(document);
        let previous =
            crate::context_bootstrap::replace_navigation_unload_event_active(scope, window, true);
        if let Some(page_swap) = page_swap {
            crate::context_bootstrap::dispatch_pageswap_for_runtime_owner(scope, window, page_swap);
        }
        if unsafe { &*host_ptr }.main_document_task_owner_is_current(owner) {
            crate::context_bootstrap::dispatch_pagehide_for_runtime_owner(scope, window);
        }
        if unsafe { &*host_ptr }.main_document_task_owner_is_current(owner)
            && unsafe { &*host_ptr }.document_activity().visible
            && unsafe { &mut *host_ptr }
                .dom_host_mut()
                .set_document_visibility_hidden_for_handle(document, true)
            && let Some(target) = unsafe { &mut *host_ptr }
                .bridge
                .wrap_handle(scope, host_ptr, document)
            && let Ok(event) = crate::host::create_host_event(
                scope,
                "visibilitychange",
                target.into(),
                target.into(),
                true,
                false,
            )
        {
            let _ = unsafe { &mut *host_ptr }.dispatch_public_event_best_effort(
                scope,
                host_ptr,
                crate::document_runtime::EventTargetHandle::Node(document),
                event,
                "main document unload visibilitychange",
            );
        }
        if unsafe { &*host_ptr }.main_document_task_owner_is_current(owner) {
            crate::context_bootstrap::dispatch_unload_for_runtime_owner(scope, window);
            Self::dispatch_child_documents_unload_without_beforeunload(
                scope,
                host_ptr,
                descendants,
                false,
            );
        }
        crate::context_bootstrap::replace_navigation_unload_event_active(scope, window, previous);
        unsafe { &mut *host_ptr }
            .frame_owner_store
            .finish_current_main_document_unload(owner);
        unsafe { &mut *(*host_ptr).document_runtime }.cancel_window_execution_context_timers(
            crate::native_bridge::WindowExecutionContextOwner::Frame(owner.local_window_id),
        );
    }

    pub(crate) fn plan_and_commit_current_main_runtime_script_start(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime: &mut DocumentRuntime,
        node: crate::document_runtime::DomHandle,
        host_script_handle: &str,
    ) -> std::result::Result<Option<CommittedInlineClassicScript>, String> {
        let requires_trusted_types = self.requires_trusted_types_for_script(scope);
        let host_ptr: *mut PageScriptHost = self;
        if requires_trusted_types {
            let Some(reservation) =
                runtime.begin_runtime_script_text_preparation(node, host_script_handle)
            else {
                return Ok(None);
            };
            let source = runtime
                .dom_host()
                .dom()
                .direct_text_content(node)
                .unwrap_or_default();
            let prepared = crate::native_bridge::element::prepare_trusted_script_text(
                scope, host_ptr, node, &source,
            );
            runtime.release_runtime_script_text_preparation(reservation);
            if prepared.is_none() {
                return Ok(None);
            }
        }

        let Some(plan) = runtime.host_plan_script_start(node, host_script_handle) else {
            return Ok(None);
        };
        self.commit_current_main_runtime_script_start(scope, runtime, plan)
    }

    pub(crate) fn commit_current_main_runtime_script_start(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime: &mut DocumentRuntime,
        plan: RuntimeScriptStartPlan,
    ) -> std::result::Result<Option<CommittedInlineClassicScript>, String> {
        let load_delay_binding = if plan.requires_runtime_admission() {
            let owner = self.current_main_document_task_owner().ok_or_else(|| {
                "runtime script start requires a current main Document owner".to_owned()
            })?;
            let kind = plan
                .load_delay_kind()
                .expect("runtime-script admission plan must classify its load delay");
            Some(
                self.frame_owner_store
                    .acquire_current_main_document_script_load_delay(owner, kind)
                    .ok_or_else(|| {
                        "current main Document rejected runtime script load-delay lease".to_owned()
                    })?,
            )
        } else {
            None
        };

        let initiator =
            crate::context_bootstrap::ResourceTimingInitiator::capture_window(scope, self, None);
        let plan = plan.with_resource_timing_initiator(initiator.as_str().to_owned());
        let prepared = match runtime.prepare_runtime_script_start_commit(plan) {
            Ok(prepared) => prepared,
            Err(error) => {
                if let Some(binding) = load_delay_binding {
                    let _ = self.release_main_document_script_load_delay(binding);
                }
                return Err(error);
            }
        };

        match prepared {
            PreparedRuntimeScriptStartCommit::PreparationError { node } => {
                debug_assert!(load_delay_binding.is_none());
                if !self.queue_script_preparation_error(scope, node) {
                    return Err(
                        "script preparation error route rejected the element task".to_owned()
                    );
                }
                Ok(None)
            }
            PreparedRuntimeScriptStartCommit::Noop => {
                if let Some(binding) = load_delay_binding {
                    let _ = self.release_main_document_script_load_delay(binding);
                }
                Ok(None)
            }
            PreparedRuntimeScriptStartCommit::InlineClassic {
                node,
                host_script_handle,
                source,
                fetch_metadata,
            } => {
                debug_assert!(load_delay_binding.is_none());
                Ok(Some(CommittedInlineClassicScript::new(
                    node,
                    host_script_handle,
                    source,
                    fetch_metadata,
                )))
            }
            PreparedRuntimeScriptStartCommit::InlineImportMap {
                node,
                base_url,
                source,
            } => {
                debug_assert!(load_delay_binding.is_none());
                let nonce = crate::host::script_element_nonce_for_csp(runtime.dom_host(), node)
                    .map(str::to_owned);
                let request =
                    crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                        nonce: nonce.as_deref(),
                        integrity: None,
                        parser_inserted: false,
                    };
                let host_ptr: *mut PageScriptHost = self;
                if let Some(source) =
                    crate::native_bridge::element::inline_script_source_for_execution(
                        scope, host_ptr, node, &source, request,
                    )
                {
                    runtime.register_runtime_owned_import_map_source(&source, &base_url);
                }
                Ok(None)
            }
            PreparedRuntimeScriptStartCommit::Admission {
                reservation,
                payload,
            } => {
                let binding = load_delay_binding
                    .expect("runtime-script admission must own its load-delay lease");
                let render_blocker = match payload.as_ref() {
                    RuntimeScriptAdmissionPayload::Script(script)
                        if script.fetch_metadata.render_blocking
                            && runtime.element_can_block_rendering(script.node_id) =>
                    {
                        Some(script.node_id)
                    }
                    _ => None,
                };
                let admission = RuntimeScriptAdmission::from_boxed_payload(payload, binding)
                    .capture_blob_resource(|| {
                        self.current_registered_window_execution_context_identity(
                            super::OwnerDispatchScope::Top,
                        )
                        .and_then(|identity| {
                            crate::network_host::BlobUrlFetchEnvironment::for_identity(
                                self, identity,
                            )
                        })
                    });
                if let Err(rejected) = runtime.publish_runtime_script_admission(admission) {
                    let (_, binding, _) = rejected.into_parts();
                    let _ = self.release_main_document_script_load_delay(binding);
                    runtime.cancel_runtime_script_start_admission(reservation);
                    return Err(
                        "main-Document runtime route closed before script admission".to_owned()
                    );
                }
                // Stable-source publication stores the task but cannot execute it
                // reentrantly on this owner thread, so the exact reservation is
                // committed before any consumer can observe the admission.
                runtime.finish_runtime_script_start_admission(reservation);
                if let Some(element) = render_blocker {
                    runtime.block_rendering_on(element, false);
                }
                Ok(None)
            }
        }
    }

    pub(crate) fn main_document_task_owner_is_current(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store
            .main_document_task_owner_is_current(owner)
    }

    pub(crate) fn finish_current_main_document_parsing(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentInteractiveLifecycleAction> {
        self.frame_owner_store
            .finish_current_main_document_parsing(owner)
    }

    pub(crate) fn acquire_current_main_parser_deferred_script_load_delay(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<DocumentLoadDelayTokenId> {
        self.frame_owner_store
            .acquire_current_main_parser_deferred_script_load_delay(owner)
    }

    pub(crate) fn release_main_parser_deferred_script_load_delay(
        &mut self,
        owner: FrameDocumentTaskOwner,
        token: DocumentLoadDelayTokenId,
    ) -> bool {
        self.frame_owner_store
            .release_parser_deferred_script_load_delay(owner, token)
    }

    pub(crate) fn acquire_current_main_document_script_load_delay(
        &mut self,
        owner: FrameDocumentTaskOwner,
        kind: MainDocumentScriptLoadDelayKind,
    ) -> Option<MainDocumentScriptLoadDelayLease> {
        self.frame_owner_store
            .acquire_current_main_document_script_load_delay(owner, kind)
    }

    pub(crate) fn release_main_document_script_load_delay(
        &mut self,
        binding: MainDocumentScriptLoadDelayLease,
    ) -> MainDocumentScriptLoadDelayRelease {
        self.frame_owner_store
            .release_main_document_script_load_delay(binding)
    }

    pub(crate) fn accept_current_main_style_load_event(
        &mut self,
        element: crate::document_runtime::DomHandle,
    ) -> Option<MainDocumentStyleLoadEventBinding> {
        let owner = self.current_main_document_task_owner()?;
        self.frame_owner_store
            .accept_current_main_style_load_event(owner, element)
    }

    /// Commit the lifecycle authority for a plan prepared by
    /// `DocumentRuntime`.
    ///
    /// This method deliberately does not dereference `self.document_runtime`. The
    /// caller owns the mutable runtime phase, temporarily borrows the context
    /// host only for this exact FrameOwnerStore transaction, and then applies
    /// the committed value back to the runtime synchronously.
    pub(crate) fn commit_connected_style_load_event_plan(
        &mut self,
        plan: ConnectedStyleLoadEventPlan,
    ) -> Option<ConnectedStyleLoadEventAdmission> {
        match plan {
            ConnectedStyleLoadEventPlan::LoadDelaying { element } => {
                let binding = self.accept_current_main_style_load_event(element)?;
                Some(ConnectedStyleLoadEventAdmission::LoadDelaying(binding))
            }
            ConnectedStyleLoadEventPlan::NonBlockingLink { element, document } => {
                let owner = self.accept_current_link_event_owner(element, document)?;
                Some(ConnectedStyleLoadEventAdmission::NonBlockingLink(owner))
            }
        }
    }

    fn accept_current_link_event_owner(
        &self,
        element: crate::document_runtime::DomHandle,
        document: Option<crate::document_runtime::DomHandle>,
    ) -> Option<DocumentLinkEventOwner> {
        let owner = match document {
            Some(document) => {
                if let Some(child) = self.child_browsing_context_host_for_document_handle(document)
                {
                    self.frame_owner_store
                        .current_child_document_task_owner(child)?
                } else if self
                    .lightweight_popup_document_handles
                    .contains_key(&document)
                {
                    // Preserve the existing popup task route; child frames have
                    // their own exact Document owner and never use this fallback.
                    self.current_main_document_task_owner()?
                } else {
                    return None;
                }
            }
            None => self.current_main_document_task_owner()?,
        };
        self.frame_owner_store
            .accept_current_link_event_owner(owner, element)
    }

    pub(crate) fn connected_style_document_owner_is_current(
        &self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store.document_task_owner_is_current(owner)
    }

    pub(crate) fn connected_style_document_realm(
        &self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> Option<crate::frame_owner_model::FrameRealmId> {
        self.frame_owner_store
            .current_materialized_realm_id_for_document_task_owner(owner)
    }

    pub(crate) fn connected_style_network_frame_id(
        &self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> Option<String> {
        // Network records use None for the root frame so the protocol can
        // supply its target ID instead of the renderer's internal main ID.
        self.frame_owner_store
            .child_frame_id_for_document_task_owner(owner)
            .map(|id| id.0.clone())
    }

    pub(crate) fn connected_style_resource_timing_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> Option<v8::Local<'s, v8::Context>> {
        self.frame_owner_store
            .resource_timing_realm_for_document_task_owner(owner)?;
        let window = super::WindowExecutionContextOwner::Frame(owner.local_window_id);
        self.window_execution_contexts
            .get(&window)
            .map(|binding| binding.context(scope))
    }

    pub(crate) fn main_style_load_event_is_current(
        &self,
        binding: MainDocumentStyleLoadEventBinding,
    ) -> bool {
        self.frame_owner_store
            .main_style_load_event_is_current(binding)
    }

    pub(crate) fn settle_main_style_load_event(
        &mut self,
        binding: MainDocumentStyleLoadEventBinding,
    ) -> DocumentLoadDelaySettlement {
        self.frame_owner_store.settle_main_style_load_event(binding)
    }

    pub(crate) fn accept_current_main_image_load_delay(
        &mut self,
        element: crate::document_runtime::DomHandle,
        delays_load: bool,
    ) -> Option<MainDocumentImageLoadDelayBinding> {
        let owner = self.current_main_document_task_owner()?;
        self.frame_owner_store
            .accept_current_main_image_load_delay(owner, element, delays_load)
    }

    pub(crate) fn main_image_load_delay_is_current(
        &self,
        binding: MainDocumentImageLoadDelayBinding,
    ) -> bool {
        self.frame_owner_store
            .main_image_load_delay_is_current(binding)
    }

    pub(crate) fn settle_main_image_load_delay(
        &mut self,
        binding: MainDocumentImageLoadDelayBinding,
    ) -> DocumentLoadDelaySettlement {
        self.frame_owner_store.settle_main_image_load_delay(binding)
    }

    pub(crate) fn accept_current_main_media_load_delay(
        &mut self,
        element: crate::document_runtime::DomHandle,
    ) -> Option<MainDocumentMediaLoadDelayBinding> {
        let owner = self.current_main_document_task_owner()?;
        self.frame_owner_store
            .accept_current_main_media_load_delay(owner, element)
    }

    pub(crate) fn settle_main_media_load_delay(
        &mut self,
        binding: MainDocumentMediaLoadDelayBinding,
    ) -> DocumentLoadDelaySettlement {
        self.frame_owner_store.settle_main_media_load_delay(binding)
    }

    #[cfg(test)]
    pub(crate) fn current_main_document_has_async_script_load_delay(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .current_main_document_has_async_script_load_delay(owner)
    }

    #[cfg(test)]
    pub(crate) fn current_main_document_has_style_load_event_delay(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .current_main_document_has_style_load_event_delay(owner)
    }

    #[cfg(test)]
    pub(crate) fn current_main_document_has_parser_deferred_script_load_delay(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .current_main_document_has_parser_deferred_script_load_delay(owner)
    }

    pub(crate) fn apply_current_main_document_interactive_transition(
        &mut self,
        action: MainDocumentInteractiveLifecycleAction,
    ) -> bool {
        self.frame_owner_store
            .apply_current_main_document_interactive_transition(action)
    }

    pub(crate) fn prepare_current_main_document_domcontentloaded_transition(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentDomContentLoadedLifecycleAction> {
        self.frame_owner_store
            .prepare_current_main_document_domcontentloaded_transition(owner)
    }

    pub(crate) fn current_main_document_domcontentloaded_transition_is_ready(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .current_main_document_domcontentloaded_transition_is_ready(owner)
    }

    pub(crate) fn apply_current_main_document_domcontentloaded_transition(
        &mut self,
        action: MainDocumentDomContentLoadedLifecycleAction,
    ) -> bool {
        self.frame_owner_store
            .apply_current_main_document_domcontentloaded_transition(action)
    }

    pub(crate) fn prepare_current_main_document_complete_transition(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentCompleteLifecycleAction> {
        self.frame_owner_store
            .prepare_current_main_document_complete_transition(owner)
    }

    #[cfg(test)]
    pub(crate) fn current_main_document_complete_transition_is_ready(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .current_main_document_complete_transition_is_ready(owner)
            .map(|ready| ready || self.current_main_document_window_load_is_ready(owner))
    }

    pub(crate) fn stop_current_main_document_loading(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<bool> {
        self.frame_owner_store
            .stop_current_main_document_loading(owner)
    }

    pub(crate) fn apply_current_main_document_complete_transition(
        &mut self,
        action: MainDocumentCompleteLifecycleAction,
    ) -> bool {
        self.frame_owner_store
            .apply_current_main_document_complete_transition(action)
    }

    pub(crate) fn current_main_document_window_load_is_ready(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store
            .current_main_document_window_load_is_ready(owner)
            && !self.media_delays_document_load_event(self.document_handle())
    }

    pub(crate) fn current_main_document_load_waits_for_resources(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store
            .current_main_document_load_waits_for_resources(owner)
    }

    pub(crate) fn begin_current_main_document_load_dispatch(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        if self.media_delays_document_load_event(self.document_handle()) {
            self.frame_owner_store
                .defer_current_main_document_load_for_resources(owner);
            return false;
        }
        self.frame_owner_store
            .begin_current_main_document_load_dispatch(owner)
    }

    pub(crate) fn finish_current_main_document_load_dispatch(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentLoadCompletionState> {
        self.frame_owner_store
            .finish_current_main_document_load_dispatch(owner)
    }

    pub(crate) fn finish_current_main_document_domcontentloaded_dispatch(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store
            .finish_current_main_document_domcontentloaded_dispatch(owner)
    }

    pub(crate) fn take_main_document_completion_check(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentCompletionCheck> {
        self.frame_owner_store
            .take_main_document_completion_check(owner)
    }

    pub(crate) fn current_main_document_load_has_dispatched(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.frame_owner_store
            .current_main_document_load_has_dispatched(owner)
    }

    pub(crate) fn current_main_document_load_completion_state(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<MainDocumentLoadCompletionState> {
        self.frame_owner_store
            .current_main_document_load_completion_state(owner)
    }
}
