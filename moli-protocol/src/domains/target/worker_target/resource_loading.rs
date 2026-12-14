use super::*;
use moli_core::network::ResourceInterceptionEvent;

pub(crate) fn prepare(
    conn: &mut CdpConnection,
    route: CdpSessionRoute,
    event: ResourceInterceptionEvent,
    source: Option<moli_core::RendererOutputCursor>,
) -> Option<Vec<BackgroundProtocolEvent>> {
    let owner = CommandOwnerScope::for_route(route);
    let outputs = match event {
        ResourceInterceptionEvent::Network(item) => {
            let delivery = conn.ingest_worker_network_output(&owner, &item)?;
            network::NetworkPreparedOutputs::from_renderer_live_delivery(delivery)
        }
        _ if !conn.owner_has_worker_resource_target(&owner) => return None,
        ResourceInterceptionEvent::Request { info, pause } => {
            let route = owner.explicit_route()?;
            crate::domains::fetch::worker_fetch_pause_prepared_outputs(
                conn,
                &owner,
                route.browser_context_id()?.to_owned(),
                route.target_id()?.to_owned(),
                *info,
                pause,
            )
        }
        ResourceInterceptionEvent::Continue { event, pause } => {
            let action = crate::domains::activity::prepare_worker_subresource_continue_action(
                conn, &owner, *event, pause,
            );
            network::NetworkPreparedOutputs::from_worker_continue(action)
        }
    };
    Some(outputs.project_worker(conn, &owner, source))
}

/// Resource events are admitted in source order. The same batch can contain
/// a pause, its run's stop, and requests from a restarted worker, so retire
/// the requests here rather than while capturing the lifecycle batch.
pub(super) fn retire_service_worker_run(
    conn: &mut CdpConnection,
    run: &TargetServiceWorkerRunIdentity,
) -> Vec<BackgroundProtocolEvent> {
    use moli_core::page::{ScriptNetworkOutputItem, SubresourceBodyFinished};

    let version = run.version();
    let context_id = version.browser_context_id();
    let target_id = version.target_id();
    let Some(target) = conn
        .browser_context_by_id_mut(context_id)
        .and_then(|context| context.service_worker_target_mut(target_id))
        .filter(|target| target.version_identity(context_id).as_ref() == Some(version))
    else {
        return Vec::new();
    };
    target.resources.fetch_owner.retire_worker_requests();
    let handles = target.resources.runtime_slot.active_worker_requests();
    let mut events = Vec::new();
    for handle in handles {
        // The renderer drops late output from a stopped run. Feed outstanding
        // requests through the usual Network terminal and request-ID handling.
        let terminal = ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            SubresourceBodyFinished::failed(
                handle,
                moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned(),
            ),
        ));
        if let Some(output) = prepare(
            conn,
            CdpSessionRoute::ServiceWorkerTarget {
                browser_context_id: context_id.to_owned(),
                target_id: target_id.to_owned(),
            },
            ResourceInterceptionEvent::Network(Box::new(terminal)),
            None,
        ) {
            events.extend(output);
        }
    }
    if let Some(target) = conn
        .browser_context_by_id_mut(context_id)
        .and_then(|context| context.service_worker_target_mut(target_id))
    {
        target.resources.runtime_slot.retire_worker_network_state();
    }
    events
}
