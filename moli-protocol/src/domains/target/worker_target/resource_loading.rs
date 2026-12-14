use super::*;
use moli_core::network::ResourceInterceptionEvent;

pub(crate) fn prepare(
    conn: &mut CdpConnection,
    browser_context_id: String,
    target_id: String,
    event: ResourceInterceptionEvent,
    source: Option<moli_core::RendererOutputCursor>,
) -> Option<Vec<BackgroundProtocolEvent>> {
    conn.browser_context_by_id(&browser_context_id)?
        .worker_resource_target(&target_id)?;
    let route = if conn
        .browser_context_by_id(&browser_context_id)?
        .shared_worker_target(&target_id)
        .is_some()
    {
        CdpSessionRoute::SharedWorkerTarget {
            browser_context_id: browser_context_id.clone(),
            target_id: target_id.clone(),
        }
    } else if conn
        .browser_context_by_id(&browser_context_id)?
        .service_worker_target(&target_id)
        .is_some()
    {
        CdpSessionRoute::ServiceWorkerTarget {
            browser_context_id: browser_context_id.clone(),
            target_id: target_id.clone(),
        }
    } else {
        CdpSessionRoute::DedicatedWorkerTarget {
            browser_context_id: browser_context_id.clone(),
            target_id: target_id.clone(),
        }
    };
    let owner = CommandOwnerScope::for_route(route);
    let outputs = match event {
        ResourceInterceptionEvent::Network(item) => {
            let delivery =
                conn.ingest_worker_network_output(&browser_context_id, &target_id, &item)?;
            network::NetworkPreparedOutputs::from_renderer_live_delivery(delivery)
        }
        ResourceInterceptionEvent::Request { info, pause } => {
            crate::domains::fetch::worker_fetch_pause_prepared_outputs(
                conn,
                &owner,
                browser_context_id,
                target_id,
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
    target.fetch_owner.retire_worker_requests();
    let handles = target.runtime_slot.active_worker_requests();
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
            context_id.to_owned(),
            target_id.to_owned(),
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
        target.runtime_slot.retire_worker_network_state();
    }
    events
}
