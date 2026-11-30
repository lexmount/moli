use super::*;
#[cfg(test)]
use crate::domains::activity::ProtocolOutputProjectionContext;

#[cfg(test)]
pub(in crate::domains) fn project_downloads(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    payloads: &mut ProtocolOutputPayloads,
) {
    let Some(activations) = payloads
        .input_mut()
        .and_then(InputPreparedOutputSlot::take_download_activations)
    else {
        return;
    };
    let owner = context.owner().clone();
    for activation in activations {
        admit_renderer_download(
            conn,
            &owner,
            activation,
            context.command.protocol_events_mut(),
        );
    }
}

pub(in crate::domains) fn admit_renderer_download(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    activation: RendererPendingDownloadActivation,
    output: &mut Vec<crate::conn::BackgroundProtocolEvent>,
) {
    match conn.prepare_pending_download_activation_delivery(owner, activation, true) {
        Ok(delivery) => delivery.publish(conn, output),
        Err(error) => tracing::warn!(%error, "pending download activation admission failed"),
    }
}
