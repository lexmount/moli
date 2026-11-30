use anyhow::Result;

use super::*;
use crate::conn::CommandWorkflowContext;

pub(crate) struct PreparedInputOutputProjection(
    Vec<Result<crate::conn::PreparedDownloadActivationDelivery>>,
);

impl PreparedInputOutputProjection {
    pub(in crate::domains) fn take(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        payloads: &mut ProtocolOutputPayloads,
    ) -> Option<Self> {
        let activations = payloads.input_mut()?.take_download_activations()?;
        Some(Self::prepare_downloads(conn, owner, activations))
    }

    pub(super) fn prepare_downloads(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        activations: Vec<RendererPendingDownloadActivation>,
    ) -> Self {
        Self(
            activations
                .into_iter()
                .map(|activation| {
                    conn.prepare_pending_download_activation_delivery(owner, activation, true)
                })
                .collect(),
        )
    }

    pub(crate) async fn run(self, context: &mut CommandWorkflowContext) {
        let mut events = Vec::new();
        for delivery in self.0 {
            match delivery {
                Ok(delivery) => delivery.run(&mut events).await,
                Err(error) => {
                    tracing::warn!(%error, "pending download activation failed during protocol output projection");
                }
            }
        }
        let mut output = CommandOutputPlan::default();
        output.extend_background_events(events);
        context.retain_output(output);
    }
}
