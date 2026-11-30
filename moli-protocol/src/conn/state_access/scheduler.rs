//! Finite operations used by the production scheduler. No operation lends the
//! connection, a state guard, or an asynchronous connection borrow to callers.

use super::ProtocolWorkflowState;
use crate::conn::*;
use crate::domains::page::{
    CompletedPageScreencastCapture, PageScreencastCaptureCompletion, PageScreencastCaptureStart,
    PageScreencastRegistration, PageScreencastSubscriptionStatus,
};
use crate::{
    AutomationCommand, BackgroundNavigationCompletion, RuntimeCommandOutputBarrierCompletion,
    RuntimeCommandOutputBarrierPermit,
};
use anyhow::Result;
use moli_core::page::RendererVisualStateToken;

impl ProtocolWorkflowState<'_> {
    pub fn browsing_context_owner(&self, context: &str) -> Option<crate::frame_index::FrameRecord> {
        self.connection.browsing_context_owner(context)
    }

    pub fn frame_index_snapshot(&self) -> crate::frame_index::FrameIndex {
        self.connection.frame_index_snapshot()
    }

    #[cfg(feature = "test-support")]
    pub fn queue_location_navigation_with_a_document_fact_for_test(
        self,
        target_id: &str,
        message: serde_json::Value,
    ) -> (moli_core::RendererOutputCursor, BackgroundProtocolEvent) {
        let conn = self.connection;
        let owner = CommandOwnerScope::for_route(
            conn.target_session_route_for_target_id(target_id).unwrap(),
        );
        let document = conn
            .target_root_document_lifecycle_identity_for_owner(&owner)
            .unwrap();
        let page = conn
            .target_page_residence_identity_for_owner(&owner)
            .unwrap();
        let route = conn
            .target_root_document_output_identity_for_owner(&owner, document)
            .unwrap();
        let event = BackgroundProtocolEvent::inspector_message(message, None)
            .bind_to_root_document_route(conn, &route)
            .unwrap();
        let cursor = moli_core::RendererOutputCursor::new_for_test(
            moli_core::RendererOutputStreamIdentity::new_page_for_protocol_test(
                document.frame.page_id,
            ),
            1,
        );
        let start = conn.scheduler_state.protocol_work_publication_mark();
        conn.publish_prepared_top_level_navigation_owner_action(
            &owner,
            page,
            moli_core::page::RendererDocumentSourcedTopLevelLocationNavigation::new(
                document,
                "data:text/html,<title>replacement</title>".to_owned(),
            ),
            Some(cursor),
        );
        conn.scheduler_state
            .bind_renderer_output_source_since(start, cursor);
        (cursor, event)
    }

    #[cfg(feature = "test-support")]
    pub fn queue_page_close_with_cleanup_for_test(
        self,
        source: moli_core::RendererOutputCursor,
        native: moli_core::RendererOutputFence,
        event: BackgroundProtocolEvent,
    ) {
        let conn = self.connection;
        let owner = CommandOwnerScope::capture(conn, None);
        let target = conn
            .target_owner_identity_for_owner(&owner)
            .and_then(|(_, target)| target)
            .unwrap_or_else(|| crate::DEFAULT_CDP_PAGE_TARGET_ID.to_owned());
        let action =
            crate::domains::page::PageTargetTerminationOwnerAction::new(conn, owner, target);
        let cleanup = conn.publish_cleanup_output(vec![event], vec![native], Some(source));
        conn.publish_page_target_termination_after_output(
            action,
            crate::conn::CommandResponseFlushContext::default(),
            Some(source),
            Some(cleanup),
        );
    }

    #[cfg(feature = "test-support")]
    pub fn publish_independent_result_for_test(
        self,
        source: moli_core::RendererOutputCursor,
        event: BackgroundProtocolEvent,
    ) {
        self.connection
            .publish_independent_output(vec![event], Vec::new(), None, Some(source));
    }

    #[cfg(feature = "test-support")]
    pub fn hold_renderer_for_test(
        self,
        context: &crate::automation::AutomationContext,
    ) -> crate::test_support::HeldRenderer {
        crate::test_support::hold_renderer(self.connection, context)
    }

    #[cfg(feature = "test-support")]
    pub fn arm_background_navigation_for_test(
        self,
        target_id: &str,
        loader_id: &str,
    ) -> crate::test_support::BackgroundNavigationRequestFixture {
        crate::test_support::arm_background_navigation_request_for_target(
            self.connection,
            target_id,
            loader_id,
        )
    }

    #[cfg(feature = "test-support")]
    pub fn settle_background_navigation_for_test(
        self,
        navigation: &crate::test_support::BackgroundNavigationRequestFixture,
    ) -> bool {
        crate::test_support::settle_background_navigation_request(self.connection, navigation)
    }

    #[cfg(feature = "test-support")]
    pub fn push_page_javascript_dialog_for_test(
        self,
        context: &crate::automation::AutomationContext,
        dialog: moli_core::page::RendererPendingJavaScriptDialog,
    ) {
        crate::test_support::push_page_javascript_dialog(self.connection, context, dialog);
    }

    #[cfg(feature = "test-support")]
    pub fn has_pending_document_navigation_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> bool {
        self.connection
            .has_pending_document_navigation_for_session_owner(session_id)
    }

    pub fn admit_runtime_command_output_barrier(
        self,
        command_id: u64,
        session_id: Option<&str>,
    ) -> Option<RuntimeCommandOutputBarrierPermit> {
        self.connection
            .admit_runtime_command_output_barrier(command_id, session_id)
    }

    pub fn release_runtime_command_output_barrier_turn(
        self,
        permit: RuntimeCommandOutputBarrierPermit,
    ) -> RuntimeCommandOutputBarrierCompletion {
        self.finish_runtime_command_output_barrier(permit, false)
    }

    #[cfg(test)]
    pub(crate) fn cancel_runtime_command_output_barrier_turn(
        self,
        permit: RuntimeCommandOutputBarrierPermit,
    ) -> RuntimeCommandOutputBarrierCompletion {
        self.finish_runtime_command_output_barrier(permit, true)
    }

    fn finish_runtime_command_output_barrier(
        self,
        permit: RuntimeCommandOutputBarrierPermit,
        cancelled: bool,
    ) -> RuntimeCommandOutputBarrierCompletion {
        let (terminal, ready) =
            self.connection
                .with_runtime_command_output_barriers(move |conn, barriers| {
                    barriers.prepare_completion(conn, permit, cancelled)
                });
        self.connection.project_released_runtime_outputs(ready);
        RuntimeCommandOutputBarrierCompletion::new(
            terminal,
            CdpTurnOutcome::new_with_protocol_events(
                Vec::new(),
                self.connection.take_scheduler_events(),
            ),
        )
    }

    pub fn background_navigation_target_id_for_event(
        &self,
        event: &BackgroundProtocolEvent,
    ) -> Option<String> {
        self.connection
            .background_navigation_target_id_for_event(event)
    }

    pub fn begin_command_response_flush_permit(
        self,
    ) -> (CommandResponseFlushPermit, CommandResponseFlushContext) {
        self.connection.begin_command_response_flush_permit()
    }

    pub fn capture_devtools_document_lifecycle_wait_key(
        self,
        context: &AutomationContext,
        expected_loader_id: &str,
        milestone: moli_core::page::RendererDocumentLifecycleMilestone,
    ) -> Option<DevToolsDocumentLifecycleWaitKey> {
        self.connection
            .capture_devtools_document_lifecycle_wait_key(context, expected_loader_id, milestone)
    }

    pub fn complete_automation_command_dispatch(
        self,
        completed: CompletedAutomationCommandDispatch,
    ) -> AutomationCommandTaskStep {
        self.connection
            .complete_automation_command_dispatch(completed)
    }

    pub fn complete_document_activity_update(
        self,
        update: CompletedDocumentActivityUpdate,
    ) -> CdpRendererOwnerTurnOutcome {
        self.connection.complete_document_activity_update(update)
    }

    pub fn complete_page_screencast_frame_capture(
        self,
        completed: CompletedPageScreencastCapture,
    ) -> PageScreencastCaptureCompletion {
        self.connection
            .complete_page_screencast_frame_capture(completed)
    }

    pub fn devtools_context_document_navigation_state(
        self,
        context: &AutomationContext,
    ) -> DevToolsDocumentNavigationState {
        self.connection
            .devtools_context_document_navigation_state(context)
    }

    pub fn devtools_context_routes_to_top_level_target(
        &self,
        context: &crate::automation::AutomationContext,
    ) -> bool {
        self.connection
            .devtools_context_routes_to_top_level_target(context)
    }

    pub fn devtools_document_lifecycle_wait_state(
        self,
        context: &AutomationContext,
        key: &DevToolsDocumentLifecycleWaitKey,
    ) -> DevToolsDocumentLifecycleWaitState {
        self.connection
            .devtools_document_lifecycle_wait_state(context, key)
    }

    pub fn disable_file_dialog_opened_listener_for_target(self, target_id: &str) -> bool {
        self.connection
            .disable_file_dialog_opened_listener_for_target(target_id)
    }

    pub fn disable_network_listener_for_target(self, target_id: &str) -> bool {
        self.connection
            .disable_network_listener_for_target(target_id)
    }

    pub fn disable_webdriver_bidi_download_events(self) -> bool {
        self.connection.disable_webdriver_bidi_download_events()
    }

    pub fn document_residence_identity_for_devtools_context(
        self,
        context: &AutomationContext,
    ) -> Option<DevToolsDocumentResidenceIdentity> {
        self.connection
            .document_residence_identity_for_devtools_context(context)
    }

    pub fn enable_file_dialog_opened_listener_for_target(self, target_id: &str) -> bool {
        self.connection
            .enable_file_dialog_opened_listener_for_target(target_id)
    }

    pub fn enable_network_listener_for_target(self, target_id: &str) -> bool {
        self.connection
            .enable_network_listener_for_target(target_id)
    }

    pub fn enable_webdriver_bidi_download_events(self) -> bool {
        self.connection.enable_webdriver_bidi_download_events()
    }

    pub fn fail_automation_command_wait(
        self,
        owner: PendingAutomationCommandDispatch,
        failure: crate::OwnedProtocolWaitFailure,
    ) -> AutomationCommandTaskStep {
        self.connection.fail_automation_command_wait(owner, failure)
    }

    pub fn has_attached_devtools_session(&self, session_id: &str) -> bool {
        self.connection.has_attached_devtools_session(session_id)
    }

    pub fn has_inflight_background_navigation(&self) -> bool {
        self.connection.has_inflight_background_navigation()
    }

    pub fn has_inflight_background_navigation_for_devtools_context(
        &self,
        context: &crate::automation::AutomationContext,
    ) -> bool {
        self.connection
            .has_inflight_background_navigation_for_devtools_context(context)
    }

    /// A native document can already identify its loader while its Page handle
    /// is still returning to the target. A script must capture the adopted Page.
    pub fn target_script_waits_for_page_adoption(&self, target: &str) -> bool {
        let Some(route) = self.connection.target_session_route_for_target_id(target) else {
            return false;
        };
        let owner = CommandOwnerScope::for_route(route);
        self.connection
            .runtime_session_owner_slot_for_owner(&owner)
            .is_some_and(|slot| {
                (slot.initial_document_page_build_waiter().is_some()
                    || slot.navigation_page_adoption_waiter().is_some())
                    && crate::conn::RuntimePageScope::capture(self.connection, &owner).is_err()
            })
    }

    pub fn has_inflight_background_navigation_for_target(&self, target_id: &str) -> bool {
        self.connection
            .has_inflight_background_navigation_for_target(target_id)
    }

    pub fn has_pending_javascript_dialog(&self) -> bool {
        self.connection.has_pending_javascript_dialog()
    }

    pub fn has_pending_javascript_dialog_for_devtools_context(
        &self,
        context: &AutomationContext,
    ) -> bool {
        self.connection
            .has_pending_javascript_dialog_for_devtools_context(context)
    }

    pub fn has_current_javascript_dialog_for_devtools_context(
        &self,
        context: &crate::automation::AutomationContext,
    ) -> bool {
        self.connection
            .has_current_javascript_dialog_for_devtools_context(context)
    }

    pub fn page_screencast_subscription_status(
        self,
        registration: &PageScreencastRegistration,
    ) -> PageScreencastSubscriptionStatus {
        self.connection
            .page_screencast_subscription_status(registration)
    }

    pub fn project_protocol_local_command_outputs_turn(
        self,
        session_id: Option<&str>,
    ) -> CdpTurnOutcome {
        self.connection
            .project_protocol_local_command_outputs_turn(session_id)
    }

    pub fn publish_default_browser_target(self) {
        self.connection.publish_default_browser_target()
    }

    pub fn release_devtools_document_lifecycle_wait_key(
        self,
        context: &AutomationContext,
        key: &DevToolsDocumentLifecycleWaitKey,
    ) -> bool {
        self.connection
            .release_devtools_document_lifecycle_wait_key(context, key)
    }

    pub fn renderer_document_navigation_is_suspended_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> bool {
        self.connection
            .renderer_document_navigation_is_suspended_for_session_owner(session_id)
    }

    pub fn renderer_output_cursor_is_outstanding(
        &self,
        cursor: moli_core::RendererOutputCursor,
    ) -> bool {
        self.connection
            .renderer_output_cursor_is_outstanding(cursor)
    }

    pub fn renderer_output_cursor_is_projected(
        &self,
        cursor: moli_core::RendererOutputCursor,
    ) -> bool {
        self.connection.renderer_output_cursor_is_projected(cursor)
    }

    pub fn replace_root_target_discovery_enabled(self, enabled: bool) -> bool {
        self.connection
            .replace_root_target_discovery_enabled(enabled)
    }

    pub fn route_registered_runtime_inspector_response_into(
        self,
        response: RuntimeInspectorResponseReady,
        response_events: &mut Vec<BackgroundProtocolEvent>,
        background_events: &mut Vec<BackgroundProtocolEvent>,
    ) {
        self.connection
            .route_registered_runtime_inspector_response_into(
                response,
                response_events,
                background_events,
            )
    }

    pub fn session_is_closing(&self, session_id: &str) -> bool {
        self.connection.session_is_closing(session_id)
    }

    pub fn register_automation_javascript_dialog_handler(
        self,
        protocol: crate::automation::FrontendProtocol,
        wait_enabled: bool,
    ) -> bool {
        self.connection
            .register_automation_javascript_dialog_handler(protocol, wait_enabled)
    }

    pub fn register_bidi_javascript_dialog_handler(
        self,
        handlers: crate::automation::DevToolsJavaScriptDialogHandlers,
    ) {
        self.connection
            .register_bidi_javascript_dialog_handler(handlers);
    }

    pub fn unregister_automation_javascript_dialog_handler(
        self,
        protocol: crate::automation::FrontendProtocol,
    ) -> Vec<BackgroundProtocolEvent> {
        self.connection
            .unregister_automation_javascript_dialog_handler(protocol)
    }

    pub fn has_automation_javascript_dialog_handler(&self) -> bool {
        self.connection.has_automation_javascript_dialog_handler()
    }

    pub fn set_runtime_inspector_response_ready_sender(
        self,
        sender: RuntimeInspectorResponseReadySender,
    ) {
        self.connection
            .set_runtime_inspector_response_ready_sender(sender)
    }

    pub fn start_automation_command_dispatch(
        self,
        command: AutomationCommand,
    ) -> AutomationCommandTaskStep {
        self.connection.start_automation_command_dispatch(command)
    }

    pub fn automation_page_host_scope(
        self,
        context: &crate::automation::AutomationContext,
    ) -> Option<crate::conn::ProtocolPageHostScope> {
        self.connection.automation_page_host_scope(context)
    }

    pub fn automation_page_host_can_start_operation(
        self,
        scope: &crate::conn::ProtocolPageHostScope,
    ) -> bool {
        self.connection
            .automation_page_host_can_start_operation(scope)
    }

    pub fn start_automation_command_with_navigation_admission(
        self,
        command: AutomationCommand,
    ) -> Result<AutomationCommandTaskStep, Box<PendingAutomationCommandAdmission>> {
        self.connection
            .start_automation_command_with_navigation_admission(command)
    }

    pub fn resume_automation_command_admission(
        self,
        pending: Box<PendingAutomationCommandAdmission>,
    ) -> Result<AutomationCommandTaskStep, Box<PendingAutomationCommandAdmission>> {
        self.connection.resume_automation_command_admission(pending)
    }

    pub fn start_automation_command_dispatch_with_background_command_id(
        self,
        command: AutomationCommand,
        background_id: Option<u64>,
    ) -> AutomationCommandTaskStep {
        self.connection
            .start_automation_command_dispatch_with_background_command_id(command, background_id)
    }

    pub fn start_page_screencast_frame_capture(
        self,
        registration: &PageScreencastRegistration,
        known_visual_state: Option<RendererVisualStateToken>,
    ) -> PageScreencastCaptureStart {
        self.connection
            .start_page_screencast_frame_capture(registration, known_visual_state)
    }

    pub fn tab_target_id_for_page_target_id(&self, page_target_id: &str) -> Option<String> {
        self.connection
            .tab_target_id_for_page_target_id(page_target_id)
            .map(str::to_owned)
    }

    pub fn take_background_navigation_tasks(self) -> Vec<OwnedProtocolWaitTask> {
        self.connection.take_background_navigation_tasks()
    }

    pub fn take_scheduler_events(self) -> Vec<CdpSchedulerEvent> {
        self.connection.take_scheduler_events()
    }

    pub fn take_published_protocol_work(self) -> Vec<crate::ProtocolSchedulerWork> {
        self.connection.take_published_protocol_work()
    }

    pub fn try_complete_protocol_scheduler_work_turn(
        self,
        work: crate::domains::activity::ProtocolSchedulerWork,
    ) -> Result<CdpTurnOutcome, Box<crate::domains::activity::ProtocolSchedulerWork>> {
        self.connection
            .try_complete_protocol_scheduler_work_turn(work)
    }

    pub fn try_execute_immediate_automation_command(
        self,
        command: AutomationCommand,
    ) -> Result<AutomationCommandDispatchOutcome, Box<AutomationCommand>> {
        self.connection
            .try_execute_immediate_automation_command(command)
    }

    pub fn admit_background_navigation_completion(
        self,
        completion: BackgroundNavigationCompletion,
    ) -> CdpRendererOwnerTurnOutcome {
        self.connection
            .admit_background_navigation_completion(completion)
    }

    pub fn admit_renderer_output(
        self,
        message: RendererOutputTransportMessage,
    ) -> Vec<crate::conn::CdpSchedulerEvent> {
        self.connection.admit_renderer_output(message)
    }

    pub fn worker_target_id_for_session(&self, session_id: Option<&str>) -> Option<String> {
        self.connection.worker_target_id_for_session(session_id)
    }

    pub fn forget_scheduler_deferred_inspector_reply(self, pending: PendingCdpCommandDispatch) {
        pending.forget_scheduler_deferred_inspector_reply(self.connection);
    }

    pub fn route_scheduler_deferred_inspector_response(
        self,
        pending: &mut PendingCdpCommandDispatch,
        response: RuntimeInspectorResponseReady,
    ) -> bool {
        pending.route_scheduler_deferred_inspector_response(self.connection, response)
    }

    pub fn complete_scheduler_deferred_inspector_reply(
        self,
        pending: PendingCdpCommandDispatch,
    ) -> CompletedCdpCommandDispatch {
        pending.complete_scheduler_deferred_inspector_reply(self.connection)
    }

    pub fn protocol_work_predecessor_is_projected(
        &self,
        work: &crate::domains::activity::ProtocolSchedulerWork,
    ) -> bool {
        work.renderer_output_predecessor_is_projected(self.connection)
    }

    pub fn background_event_is_current(&self, event: &BackgroundProtocolEvent) -> bool {
        event.route_is_current(self.connection)
    }
}
