use super::*;
use crate::conn::{
    BrowserContext, CdpSchedulerEvent, CdpTargetFilter, PendingProtocolSchedulerWork,
};
use crate::domains::activity::RendererPublicationOwner;
use futures_util::FutureExt as _;
use moli_core::page::{RendererSharedWorkerTargetEvent, RendererSharedWorkerTargetInfo};
use moli_core::{
    RendererOutputCursor, RendererOutputItem, RendererOutputPublication, RendererOutputRecord,
    RendererOutputStreamIdentity, RendererOutputTransportMessage, RendererOwnerAction,
};
use moli_shared_worker::SharedWorkerInstanceId;

fn stream(instance: u64) -> RendererOutputStreamIdentity {
    RendererOutputStreamIdentity::new_shared_worker_for_protocol_test(instance)
}

fn connection() -> (CdpConnection, [RendererOutputStreamIdentity; 2]) {
    let mut conn = CdpConnection::new();
    conn.install_browser_context_fixture_for_test(BrowserContext::new("BID-output-owner".into()));
    conn.set_target_discovery_for_owner(None, CdpTargetFilter::default_target_discovery());
    let streams = [stream(11), stream(12)];
    for stream in streams {
        conn.scheduler_state.renderer_output_ingress.open(
            stream,
            Some(RendererPublicationOwner::BrowserContext {
                browser_context_id: "BID-output-owner".into(),
            }),
        );
    }
    (conn, streams)
}

fn fixture() -> (ProtocolStateOwner, [RendererOutputStreamIdentity; 2]) {
    let (conn, streams) = connection();
    (ProtocolStateOwner::new(conn), streams)
}

fn created(instance: u64) -> RendererSharedWorkerTargetEvent {
    RendererSharedWorkerTargetEvent::Created(RendererSharedWorkerTargetInfo {
        interception_policy: None,
        owner_local_host_id: moli_core::RendererOwnerLocalHostId::new_for_testing(9),
        instance_id: SharedWorkerInstanceId::from_u64(instance),
        url: "https://fixture.invalid/worker.js".into(),
        name: format!("worker-{instance}"),
    })
}

fn publication(
    stream: RendererOutputStreamIdentity,
    sequence: u64,
    events: Vec<RendererSharedWorkerTargetEvent>,
) -> RendererOutputTransportMessage {
    RendererOutputTransportMessage::Publication(RendererOutputPublication::new_for_test(
        RendererOutputCursor::new_for_test(stream, sequence),
        events
            .into_iter()
            .map(|event| {
                RendererOutputRecord::new_for_test(RendererOutputItem::OwnerAction(
                    RendererOwnerAction::SharedWorkerTargetLifecycle(event),
                ))
            })
            .collect(),
    ))
}

fn projection_output(
    events: Vec<CdpSchedulerEvent>,
) -> (Vec<serde_json::Value>, Vec<PendingProtocolSchedulerWork>) {
    let mut output = Vec::new();
    let mut work = Vec::new();
    for event in events {
        match event {
            CdpSchedulerEvent::RendererOutputProjected {
                output: projected, ..
            } => {
                output.extend(
                    projected
                        .into_iter()
                        .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message),
                );
            }
            CdpSchedulerEvent::ProtocolTaskPrepared { pending } => work.push(pending),
            CdpSchedulerEvent::ProtocolWorkReady => {}
            _ => panic!("unexpected Worker projection event: {event:?}"),
        }
    }
    (output, work)
}

fn admit(
    handle: &ProtocolStateHandle,
    stream: RendererOutputStreamIdentity,
    sequence: u64,
    events: Vec<RendererSharedWorkerTargetEvent>,
) -> (Vec<serde_json::Value>, Vec<PendingProtocolSchedulerWork>) {
    handle
        .with_state(|state| {
            projection_output(
                state
                    .connection
                    .admit_renderer_output(publication(stream, sequence, events)),
            )
        })
        .unwrap()
}

fn is_projected(
    handle: &ProtocolStateHandle,
    stream: RendererOutputStreamIdentity,
    sequence: u64,
) -> bool {
    handle
        .with_state(|state| {
            state.connection.renderer_output_cursor_is_projected(
                RendererOutputCursor::new_for_test(stream, sequence),
            )
        })
        .unwrap()
}

fn finish(
    handle: &ProtocolStateHandle,
    completed: crate::conn::CompletedProtocolSchedulerWork,
) -> (Vec<serde_json::Value>, Vec<PendingProtocolSchedulerWork>) {
    handle
        .with_state(|state| {
            let outcome = state
                .connection
                .complete_owned_protocol_scheduler_work(completed);
            let (events, work) = outcome.into_protocol_event_parts();
            let (projected, pending) = projection_output(work);
            let conn = state.connection;
            let retirement = conn
                .take_published_protocol_work()
                .into_iter()
                .flat_map(|work| {
                    conn.try_complete_protocol_scheduler_work_turn(work)
                        .expect("finite retirement")
                        .into_protocol_event_parts()
                        .0
                });
            let events = events
                .into_iter()
                .chain(retirement)
                .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
                .chain(projected)
                .collect();
            (events, pending)
        })
        .unwrap()
}

#[test]
fn natural_worker_facts_resolve_sequence_gap_once_without_a_projection_task() {
    let (owner, streams) = fixture();
    let handle = owner.handle();
    let destroyed = RendererSharedWorkerTargetEvent::Destroyed {
        instance_id: SharedWorkerInstanceId::from_u64(11),
    };
    let (events, pending) = admit(&handle, streams[0], 2, vec![destroyed]);
    assert!(events.is_empty() && pending.is_empty());
    assert!(!is_projected(&handle, streams[0], 2));

    let (events, pending) = admit(&handle, streams[0], 1, vec![created(11)]);
    assert!(pending.is_empty());
    assert_eq!(
        events
            .iter()
            .map(|event| event["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Target.targetCreated", "Target.targetDestroyed"]
    );
    assert!(is_projected(&handle, streams[0], 1));
    assert!(is_projected(&handle, streams[0], 2));
    let (duplicate, pending) = admit(&handle, streams[0], 1, vec![created(11)]);
    assert!(duplicate.is_empty() && pending.is_empty());
}

#[tokio::test]
async fn natural_worker_cleanup_wait_releases_its_cursor_and_retains_terminal_output() {
    let (owner, streams) = fixture();
    let handle = owner.handle();
    let (events, pending) = admit(&handle, streams[0], 1, vec![created(11), created(13)]);
    assert!(pending.is_empty());
    let target_ids = events
        .iter()
        .filter(|event| event["method"] == "Target.targetCreated")
        .map(|event| {
            event["params"]["targetInfo"]["targetId"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(target_ids.len(), 2);
    handle
        .with_state(|state| {
            let conn = state.connection;
            for (target_id, session) in target_ids
                .iter()
                .zip(["SID-held-output", "SID-independent"])
            {
                let route = conn
                    .prepare_auto_attached_shared_worker_session_binding(target_id, session.into())
                    .unwrap();
                conn.register_session_route_for_test(session, route);
            }
            conn.target_control.mark_session_closing("SID-held-output");
        })
        .unwrap();
    let (immediate, mut work) = admit(
        &handle,
        streams[0],
        2,
        vec![
            RendererSharedWorkerTargetEvent::Destroyed {
                instance_id: SharedWorkerInstanceId::from_u64(11),
            },
            RendererSharedWorkerTargetEvent::Destroyed {
                instance_id: SharedWorkerInstanceId::from_u64(13),
            },
        ],
    );
    assert!(
        immediate.is_empty(),
        "the terminal fact belongs to its retirement"
    );
    assert_eq!(work.len(), 2);
    let independent = work.pop().unwrap();
    let pending = work.pop().unwrap();
    let mut held = Box::pin(pending.clone().wait());
    assert!(
        held.as_mut().now_or_never().is_none(),
        "the original session cleanup is still held"
    );
    assert!(is_projected(&handle, streams[0], 2));
    let (events, next) = finish(&handle, independent.wait().await);
    assert!(next.is_empty());
    assert!(events.iter().any(|event| {
        event["method"] == "Target.targetDestroyed" && event["params"]["targetId"] == target_ids[1]
    }));
    let (events, pending_work) = admit(&handle, streams[1], 1, vec![created(12)]);
    assert!(pending_work.is_empty());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["method"] == "Target.targetCreated")
            .count(),
        1
    );
    assert!(is_projected(&handle, streams[1], 1));
    assert!(is_projected(&handle, streams[0], 2));
    drop(held);
    handle
        .with_state(|state| {
            state
                .connection
                .rollback_attached_session_without_event("SID-held-output");
        })
        .unwrap();
    let completed =
        tokio::time::timeout(std::time::Duration::from_secs(10), pending.clone().wait())
            .await
            .unwrap();
    drop(completed);
    let (events, next) = finish(&handle, pending.clone().wait().await);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["method"] == "Target.targetDestroyed")
            .count(),
        1
    );
    assert!(is_projected(&handle, streams[0], 2));
    assert!(next.is_empty());
    let (duplicate, next) = finish(&handle, pending.wait().await);
    assert!(duplicate.is_empty() && next.is_empty());
}

#[tokio::test]
async fn natural_worker_inspector_observation_after_session_retirement_settles_without_rebinding() {
    use moli_core::{
        RendererProtocolObservation,
        page::{
            DevToolsSessionKey, RendererRuntimeInspectorMessage,
            RendererRuntimeInspectorMessageBatch,
        },
    };

    let (owner, streams) = fixture();
    let handle = owner.handle();
    let batch = RendererRuntimeInspectorMessageBatch::new(
        streams[0].renderer_agent(),
        DevToolsSessionKey::Attached("SID-retired-worker".into()),
        vec![RendererRuntimeInspectorMessage::protocol(
            serde_json::json!({
                "method":"Runtime.consoleAPICalled",
                "params":{"type":"log","args":[{"type":"string","value":"retired"}],"executionContextId":7,"timestamp":0},
            }),
        )],
    );
    let publication =
        RendererOutputTransportMessage::Publication(RendererOutputPublication::new_for_test(
            RendererOutputCursor::new_for_test(streams[0], 1),
            vec![RendererOutputRecord::new_for_test(
                RendererOutputItem::Observation(RendererProtocolObservation::RuntimeInspector(
                    batch,
                )),
            )],
        ));
    let events = handle
        .with_state(|state| state.connection.admit_renderer_output(publication))
        .unwrap();
    assert!(matches!(events.as_slice(),
        [CdpSchedulerEvent::RendererOutputProjected { cursor, output, .. }]
            if cursor.stream() == streams[0] && cursor.sequence() == 1 && output.is_empty()));
    assert!(is_projected(&handle, streams[0], 1));
}
