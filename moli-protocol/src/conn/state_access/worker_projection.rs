use super::ProtocolWorkflowState;
use crate::conn::{BackgroundProtocolEvent, TargetSessionDetachCleanupPlan};
use crate::domains::target::WorkerRetirementOwnerAction;
use crate::domains::target::session_disposal::{
    PreparedRemovedWorkerSession, PreparedSessionDisposal, SessionDisposalReservation,
};

impl ProtocolWorkflowState<'_> {
    pub(crate) fn start_worker_session_cleanup(
        self,
        reservation: SessionDisposalReservation,
    ) -> Option<PreparedSessionDisposal> {
        reservation.start_live(self.connection)
    }

    pub(crate) fn start_removed_worker_session_cleanup(
        self,
        reservation: SessionDisposalReservation,
        detachment: TargetSessionDetachCleanupPlan,
    ) -> PreparedRemovedWorkerSession {
        PreparedRemovedWorkerSession::start(self.connection, reservation, detachment)
    }

    pub(crate) fn publish_worker_retirement(
        self,
        action: WorkerRetirementOwnerAction,
        events: Vec<BackgroundProtocolEvent>,
        native: Vec<moli_core::RendererOutputFence>,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        let conn = self.connection;
        let cleanup = (!events.is_empty() || !native.is_empty())
            .then(|| conn.publish_cleanup_output(events, native, source));
        conn.publish_protocol_work(move |sequence| {
            let mut work =
                crate::ProtocolSchedulerWork::worker_retirement_owner_action(sequence, action)
                    .after_cleanup_delivery(cleanup);
            if let Some(source) = source {
                work.bind_renderer_delivery_predecessor(source);
            }
            work
        });
    }

    pub(crate) fn admit_context_worker_shutdown(
        self,
        outputs: crate::domains::target::WorkerTargetOutputProjection,
        context: &mut crate::conn::CommandWorkflowContext,
    ) -> Vec<Vec<crate::domains::target::WorkerRetirementWork>> {
        outputs.admit(self.connection, context, None)
    }

    pub(crate) fn commit_context_worker_shutdown(
        self,
        action: WorkerRetirementOwnerAction,
    ) -> Vec<BackgroundProtocolEvent> {
        action.finish(self.connection)
    }
}
