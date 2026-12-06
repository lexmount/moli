use super::ProtocolWorkflowState;
use crate::conn::{BackgroundProtocolEvent, CommandOwnerScope, FailedInitialDocumentPageBuild};

impl ProtocolWorkflowState<'_> {
    pub(crate) fn finish_popup_navigation(
        self,
        owner: CommandOwnerScope,
        host: crate::conn::PageTargetHostIdentity,
    ) -> Vec<BackgroundProtocolEvent> {
        let mut events = Vec::new();
        if self
            .connection
            .page_target_host_identity_for_owner(&owner)
            .is_some_and(|current| host.matches(&current))
        {
            crate::domains::target::emit_target_info_changed_for_owner_background_event(
                self.connection,
                &mut events,
                &owner,
            );
        }
        events
    }

    pub(crate) fn prepare_page_close_cleanup(
        self,
        action: &crate::domains::page::PageTargetTerminationOwnerAction,
        pending: crate::conn::DrainedFetchRequests,
    ) -> Option<crate::domains::fetch::PreparedFetchCleanup> {
        let owner = action.protocol_scope()?;
        action
            .is_current_host(self.connection)
            .then(|| crate::domains::fetch::prepare_page_close(self.connection, &owner, pending))
    }

    pub(crate) fn publish_page_close_after_cleanup(
        self,
        action: crate::domains::page::PageTargetTerminationOwnerAction,
        output: crate::conn::CommandResponseFlushContext,
        source: Option<moli_core::RendererOutputCursor>,
        events: Vec<BackgroundProtocolEvent>,
        native: Option<moli_core::RendererOutputFence>,
    ) {
        let conn = self.connection;
        if action.is_current_host(conn) {
            let cleanup = (!events.is_empty() || native.is_some())
                .then(|| conn.publish_cleanup_output(events, native.into_iter().collect(), source));
            conn.publish_page_target_termination_after_output(action, output, source, cleanup);
        }
    }

    pub(crate) fn publish_page_output_close(
        self,
        action: crate::domains::page::PageTargetTerminationOwnerAction,
        output: crate::conn::CommandResponseFlushContext,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        if action.is_current_host(self.connection) {
            self.connection
                .publish_page_target_termination_after_command_output(action, output, source);
        }
    }
    pub(crate) fn fail_popup_initial_document(self, failed: FailedInitialDocumentPageBuild) {
        let error = self
            .connection
            .reset_failed_initial_document_page_build_for_owner(failed);
        tracing::debug!(%error, "failed to await popup initial document");
    }

    pub(crate) fn finish_popup_initialization(
        self,
        target: crate::conn::PageTargetIdentity,
        host: crate::conn::PageTargetHostIdentity,
        expected_page: Option<crate::conn::TargetPageResidenceIdentity>,
        initialized: bool,
        predecessor: Option<moli_core::RendererOutputCursor>,
    ) {
        let conn = self.connection;
        let Some(context) = conn.browser_context_by_id(target.browser_context_id()) else {
            return;
        };
        if context.closing
            || context
                .page_target(target.target_id())
                .is_none_or(|current| current.closing || !host.matches(&current.host_identity()))
        {
            return;
        }
        let current_page = conn
            .pending_target_page_residence_identity(&target)
            .or_else(|| conn.target_page_residence_identity(&target));
        if current_page.is_some() && current_page != expected_page {
            return;
        }
        let start = conn.scheduler_state.protocol_work_publication_mark();
        if initialized && current_page.is_some() {
            crate::domains::target::schedule_initial_document_target_url_navigation_after_debugger_barrier_release_for_target(conn, target.target_id(), &Default::default());
        } else {
            let action = crate::domains::page::PageTargetTerminationOwnerAction::new(
                conn,
                CommandOwnerScope::for_page_target(&target),
                target.target_id().to_owned(),
            );
            if let Some(termination) =
                crate::domains::page::TargetTermination::prepare(conn, action)
            {
                let pending = crate::conn::PendingProtocolSchedulerWork::for_termination(
                    termination,
                    conn.protocol_state_access(),
                );
                conn.scheduler_state.push_scheduler_event(
                    crate::conn::CdpSchedulerEvent::ProtocolTaskPrepared { pending },
                );
            }
        }
        if let Some(predecessor) = predecessor {
            conn.scheduler_state
                .bind_renderer_delivery_predecessor_since(start, predecessor);
        }
    }
}
