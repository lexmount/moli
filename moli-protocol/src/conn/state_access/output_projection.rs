use super::ProtocolWorkflowState;
use crate::conn::CommandWorkflowContext;

impl ProtocolWorkflowState<'_> {
    pub(crate) fn prepare_renderer_projection_batch(
        self,
        projection: crate::domains::activity::RendererOutputProjection,
        context: &mut CommandWorkflowContext,
    ) -> (
        crate::domains::activity::RendererOutputProjection,
        Option<crate::domains::activity::PreparedProtocolOutputWait>,
    ) {
        projection.prepare_batch(self.connection, context)
    }

    #[cfg(test)]
    pub(crate) fn prepare_protocol_output_projection_step(
        self,
        outputs: crate::domains::activity::PreparedProtocolOutputs,
        owner: crate::conn::CommandOwnerScope,
        context: &mut CommandWorkflowContext,
        mode: crate::domains::activity::ProtocolOutputProjectionMode,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> (
        crate::domains::activity::PreparedProtocolOutputs,
        Option<crate::domains::activity::PreparedProtocolOutputWait>,
    ) {
        outputs.prepare_next_projection_step(self.connection, owner, context, mode, source)
    }

    #[cfg(test)]
    pub(crate) fn finish_protocol_output_projection(
        self,
        outputs: crate::domains::activity::PreparedProtocolOutputs,
        owner: crate::conn::CommandOwnerScope,
        context: &mut CommandWorkflowContext,
        mode: crate::domains::activity::ProtocolOutputProjectionMode,
    ) -> crate::domains::activity::PreparedProtocolOutputs {
        outputs.finish_projection(self.connection, owner, context, mode)
    }

    #[cfg(test)]
    pub(crate) fn prepare_publication_projection_wait(
        self,
        mut projection: crate::domains::activity::PreparedPublicationOutputProjection,
        context: &mut CommandWorkflowContext,
    ) -> (
        crate::domains::activity::PreparedPublicationOutputProjection,
        Option<crate::domains::activity::PreparedProtocolOutputWait>,
    ) {
        let pending = projection.prepare_until_wait(self.connection, context, None);
        (projection, pending)
    }
}
