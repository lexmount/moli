use super::ProtocolWorkflowState;
use crate::conn::{CommandOwnerScope, CommandWorkflowContext};
use crate::domains::activity::{PreparedProtocolOutputs, ProtocolOutputProjectionMode};

impl ProtocolWorkflowState<'_> {
    pub(crate) fn project_prepared_outputs(
        self,
        outputs: PreparedProtocolOutputs,
        owner: CommandOwnerScope,
        context: &mut CommandWorkflowContext,
        source: Option<moli_core::RendererOutputCursor>,
    ) {
        let _ = outputs.project(
            self.connection,
            &owner,
            context,
            ProtocolOutputProjectionMode::All,
            source,
        );
    }
}
