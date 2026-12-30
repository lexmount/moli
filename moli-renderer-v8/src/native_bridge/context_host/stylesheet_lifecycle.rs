use super::{OwnerDispatchScope, PageScriptHost, WindowExecutionContextOwner};
use crate::{
    context_bootstrap::{ResourcePerformanceEntry, record_resource_performance_entry},
    document_runtime::{
        ConnectedStyleLoadEventAdmission, ConnectedStyleLoadEventPlan,
        DocumentContentSecurityPolicyViolation, DomHandle,
    },
    frame_owner_model::{
        DocumentLinkEventOwner, DocumentLoadDelaySettlement, DocumentStyleLoadEventBinding,
        FrameDocumentOwner, FrameDocumentTaskOwner,
    },
    stylesheet_blocking::DocumentOwnedStylesheetDiscoveryInput,
};

#[derive(Default)]
pub(crate) struct RevokedStylesheetLoads {
    pub(crate) changed_documents: Vec<FrameDocumentTaskOwner>,
    /// `DOMContentLoaded` is over there, and no other stylesheet holds `load`.
    pub(crate) documents_without_late_stylesheet: Vec<DomHandle>,
}

impl PageScriptHost {
    pub(crate) fn parser_found_in_body(&self, stylesheet_owner: DomHandle) -> bool {
        let dom_host = self.dom_host();
        let is_parser_created = dom_host
            .node(stylesheet_owner)
            .is_some_and(|node| node.flags().parser_created());

        is_parser_created
            && dom_host
                .owner_document_handle(stylesheet_owner)
                .and_then(|document| dom_host.document_body_handle_for_document(document))
                .is_some_and(|body| dom_host.dom().is_ancestor(body, stylesheet_owner))
    }

    pub(crate) fn stylesheet_task_owner_for_node(
        &self,
        element: DomHandle,
    ) -> Option<FrameDocumentTaskOwner> {
        match self.owner_dispatch_scope_for_node(element)? {
            OwnerDispatchScope::Child(child) => self.current_child_document_task_owner(child),
            OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => {
                self.current_main_document_task_owner()
            }
        }
    }

    pub(crate) fn accept_current_style_load_event(
        &mut self,
        element: DomHandle,
    ) -> Option<DocumentStyleLoadEventBinding> {
        let owner = self.stylesheet_task_owner_for_node(element)?;
        self.frame_owner_store
            .accept_current_style_load_event(owner, element)
    }

    /// Commit the lifecycle authority for a plan prepared by
    /// `DocumentRuntime`.
    ///
    /// Resolve the element's current Document and commit its exact load lease
    /// before the runtime starts stylesheet processing.
    pub(crate) fn commit_connected_style_load_event_plan(
        &mut self,
        plan: ConnectedStyleLoadEventPlan,
    ) -> Option<ConnectedStyleLoadEventAdmission> {
        match plan {
            ConnectedStyleLoadEventPlan::LoadDelaying { element } => {
                let binding = self.accept_current_style_load_event(element)?;
                Some(ConnectedStyleLoadEventAdmission::LoadDelaying(binding))
            }
            ConnectedStyleLoadEventPlan::NonBlockingLink { element } => {
                let owner = self.accept_current_main_link_event_owner(element)?;
                Some(ConnectedStyleLoadEventAdmission::NonBlockingLink(owner))
            }
        }
    }

    pub(crate) fn accept_current_main_link_event_owner(
        &self,
        element: DomHandle,
    ) -> Option<DocumentLinkEventOwner> {
        let owner = self.current_main_document_task_owner()?;
        self.frame_owner_store
            .accept_current_main_link_event_owner(owner, element)
    }

    pub(crate) fn style_load_event_is_current(
        &self,
        binding: DocumentStyleLoadEventBinding,
    ) -> bool {
        self.frame_owner_store.style_load_event_is_current(binding)
    }

    pub(crate) fn is_last_style_load_after_domcontentloaded(
        &self,
        binding: DocumentStyleLoadEventBinding,
    ) -> bool {
        self.frame_owner_store
            .is_last_style_load_after_domcontentloaded(binding)
    }

    pub(crate) fn settle_style_load_event(
        &mut self,
        binding: DocumentStyleLoadEventBinding,
    ) -> DocumentLoadDelaySettlement {
        self.frame_owner_store.settle_style_load_event(binding)
    }

    pub(crate) fn settle_revoked_stylesheet_loads(
        &mut self,
        bindings: Vec<DocumentStyleLoadEventBinding>,
    ) -> RevokedStylesheetLoads {
        let mut revoked = RevokedStylesheetLoads::default();
        for binding in bindings {
            let owner = binding.owner();
            let is_last_late_stylesheet = self.is_last_style_load_after_domcontentloaded(binding);
            if !self.settle_style_load_event(binding).settled() {
                continue;
            }

            if !revoked.changed_documents.contains(&owner) {
                revoked.changed_documents.push(owner);
            }
            if is_last_late_stylesheet {
                revoked
                    .documents_without_late_stylesheet
                    .extend(self.document_handle_of_task_owner(owner));
            }
        }
        revoked
    }

    pub(crate) fn document_handle_of_task_owner(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<DomHandle> {
        if self.current_main_document_task_owner() == Some(owner) {
            return Some(self.document_handle());
        }
        let (child, current_owner) = self
            .frame_owner_store
            .current_child_document_task_target(owner.document_owner())?;
        (current_owner == owner)
            .then(|| self.child_browsing_context_document_handle(child))
            .flatten()
    }

    pub(in crate::native_bridge::context_host) fn child_document_has_script_blocking_stylesheets(
        &self,
        owner: FrameDocumentOwner,
    ) -> bool {
        self.frame_owner_store
            .current_child_document_task_target(owner)
            .and_then(|(child, _)| self.child_browsing_context_document_handle(child))
            .is_some_and(|document| {
                !unsafe { &*self.document_runtime }
                    .parser_blocking_stylesheets_ready_for_document(document)
            })
    }

    pub(in crate::native_bridge::context_host) fn accept_child_parser_stylesheet_inputs(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        inputs: &[DocumentOwnedStylesheetDiscoveryInput],
    ) {
        if inputs.is_empty() {
            return;
        }
        let host_ptr = self as *mut Self;
        let runtime = unsafe { &mut *self.document_runtime };
        runtime.accept_child_parser_stylesheet_inputs(scope, host_ptr, inputs);
    }

    pub(crate) fn stylesheet_blocks_parser(&self, owner: FrameDocumentTaskOwner) -> bool {
        if self.current_main_document_task_owner() == Some(owner) {
            let runtime = unsafe { &*self.document_runtime };
            return !runtime
                .parser_blocking_stylesheets_ready_for_document(runtime.document_handle());
        }
        self.child_document_has_script_blocking_stylesheets(owner.document_owner())
    }

    pub(crate) fn stylesheet_blockers_changed(
        &mut self,
        owner: FrameDocumentTaskOwner,
        parser_was_blocked: bool,
    ) {
        if !self.document_task_owner_is_current(owner) {
            return;
        }
        if !parser_was_blocked {
            // A load-only stylesheet or a posted inline-style event can release
            // Window load after the script gate already opened.
            if let Some((child, _)) = self
                .frame_owner_store
                .current_child_document_task_target(owner.document_owner())
            {
                self.queue_child_document_complete_lifecycle_if_ready(child);
            }
            return;
        }
        if self.current_main_document_task_owner() == Some(owner) {
            let runtime = unsafe { &*self.document_runtime };
            if runtime.parser_blocking_stylesheets_ready_for_document(runtime.document_handle()) {
                runtime.request_main_parser_continuation_if_active();
            }
        } else {
            self.queue_child_parser_after_stylesheet_change(owner.document_owner());
        }
    }

    pub(crate) fn queue_stylesheet_fetch_csp_violations(
        &mut self,
        owner: FrameDocumentTaskOwner,
        violations: Vec<DocumentContentSecurityPolicyViolation>,
    ) {
        if violations.is_empty() {
            return;
        }
        let Some((child, current)) = self
            .frame_owner_store
            .current_child_document_task_target(owner.document_owner())
        else {
            return;
        };
        if current != owner {
            return;
        }
        if let Some((root_owner, target)) = self.current_main_document_task_owner().zip(
            self.current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Child(
                child,
            )),
        ) {
            for violation in violations {
                unsafe { &mut *self.document_runtime }
                    .enqueue_content_security_policy_violation_event_task(
                        crate::page_task_queue::ContentSecurityPolicyViolationEventTask::for_window(
                            root_owner, target, violation,
                        ),
                    );
            }
        }
    }

    pub(crate) fn record_stylesheet_resource_timing_for_child(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: FrameDocumentTaskOwner,
        entries: Vec<ResourcePerformanceEntry>,
    ) {
        let Some((child_handle, current)) = self
            .frame_owner_store
            .current_child_document_task_target(owner.document_owner())
        else {
            return;
        };
        if current != owner {
            return;
        }
        let dispatch_scope = OwnerDispatchScope::Child(child_handle);
        let execution_owner = WindowExecutionContextOwner::Frame(owner.local_window_id);
        if let Some((_, context)) =
            self.window_execution_context(scope, execution_owner, dispatch_scope)
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            for entry in entries {
                record_resource_performance_entry(scope, entry);
            }
        } else if let Some(child) = self.child_browsing_contexts.get_mut(&child_handle) {
            child.pending_stylesheet_resource_timing.extend(entries);
        }
    }

    pub(in crate::native_bridge::context_host) fn child_parser_stylesheet_pause_is_ready(
        &self,
        owner: FrameDocumentOwner,
    ) -> bool {
        self.child_document_parsers
            .is_suspended_on_parser_created_stylesheet(owner)
            && !self.child_document_has_script_blocking_stylesheets(owner)
    }

    pub(in crate::native_bridge::context_host) fn resume_child_parser_after_stylesheet_release(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
    ) -> bool {
        if !self.child_parser_stylesheet_pause_is_ready(owner) {
            return false;
        }
        let resume =
            self.resume_live_child_document_parser_after_blocker(scope, child_handle, owner);
        let resumed = resume.parser_was_resumed();
        if let Some(work) = resume.into_scheduler_work() {
            self.push_child_document_script_ready_input(work);
        }
        resumed
    }

    pub(in crate::native_bridge::context_host) fn publish_pending_child_stylesheet_resource_timing(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
    ) {
        let Some(child) = self.child_browsing_contexts.get_mut(&child_handle) else {
            return;
        };
        for entry in std::mem::take(&mut child.pending_stylesheet_resource_timing) {
            record_resource_performance_entry(scope, entry);
        }
    }
}
