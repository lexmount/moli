use anyhow::Result;

use super::ProtocolWorkflowState;
use crate::conn::{
    CommandWorkflowContext, PreparedTargetHostDelta, TargetSessionDetachCleanupPlan,
};
use crate::domains::target::{
    PreparedDedicatedWorkerProjectionDisposal, WorkerTargetLifecycleOutput,
    session_disposal::{PreparedRemovedWorkerSession, SessionDisposalIdentity},
};

impl ProtocolWorkflowState<'_> {
    pub(crate) fn project_worker_event(
        self,
        event: WorkerTargetLifecycleOutput,
        context: &mut CommandWorkflowContext,
    ) -> Option<WorkerTargetLifecycleOutput> {
        crate::domains::target::WorkerTargetOutputProjection::project_event(
            self.connection,
            context,
            event,
        )
    }

    pub(crate) fn prepare_removed_worker_projection(
        self,
        cleanup: TargetSessionDetachCleanupPlan,
    ) -> Result<PreparedRemovedWorkerSession> {
        PreparedRemovedWorkerSession::prepare(self.connection, cleanup)
    }

    pub(crate) fn finish_removed_worker_projection(
        self,
        pending: PreparedRemovedWorkerSession,
        context: &mut CommandWorkflowContext,
    ) {
        crate::domains::target::retain_events(context, pending.finish(self.connection));
    }

    pub(crate) fn prepare_dedicated_worker_projection_disposal(
        self,
        delta: Option<PreparedTargetHostDelta>,
        cleanup: TargetSessionDetachCleanupPlan,
        context: &mut CommandWorkflowContext,
    ) -> Result<PreparedDedicatedWorkerProjectionDisposal> {
        PreparedDedicatedWorkerProjectionDisposal::prepare(self.connection, delta, cleanup, context)
    }

    pub(crate) fn finish_dedicated_worker_projection_disposal(
        self,
        identity: SessionDisposalIdentity,
        cleanup: TargetSessionDetachCleanupPlan,
        failed: bool,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        PreparedDedicatedWorkerProjectionDisposal::finish(
            self.connection,
            identity,
            cleanup,
            failed,
            context,
        )
    }
}
