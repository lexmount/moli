use super::*;
use crate::network::interception_control::{InterceptionPhase, ResourceInterceptionDecision};
use crate::network::interception_output::{ResourceInterceptionContext, ResourceInterceptionEvent};
use crate::types::{
    ScriptNetworkOutputItem, SubresourceInterceptionClasses, SubresourceResourceType,
};

#[tokio::test]
async fn child_script_enabling_fetch_after_registration_keeps_one_network_identity() {
    let source = "globalThis.loaded=true;";
    let server = StaticHttpServer::spawn_with_responder(
        1,
        "Content-Type: text/javascript\r\n",
        move |_, _| source.into(),
    )
    .await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_test_vm_with_loader(server.base_url().as_str(), &loader);
    vm.eval("globalThis.frame=document.createElement('iframe');(document.body||document.documentElement||document).appendChild(frame);void frame.contentWindow;").unwrap();
    materialize_single_child_default_realm_for_test(&mut vm, "late interception child");
    vm.drain_pending_child_frame_work_for_test();
    let (_child, _owner, child_loader) = {
        let host = vm._context_host.borrow();
        let child = host.child_browsing_context_handles_in_document_order()[0];
        (
            child,
            host.current_child_document_task_owner(child).unwrap(),
            host.document_resource_loader_for_dispatch_scope(
                crate::native_bridge::OwnerDispatchScope::Child(child),
            )
            .unwrap(),
        )
    };
    // Observe the native port directly while retaining the real child authority,
    // its producer-side registration, and the production source-loading entry.
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    child_loader.bind_interception_context(
        Some(ResourceInterceptionContext::worker(None, move |event| {
            events_tx.send(event).is_ok()
        })),
        Some("child".into()),
    );
    vm.take_network_output();
    let script_url = server.base_url().join("probe.js").unwrap();
    let script = PreparedScript {
        position: 0,
        node_id: NodeId::new(0),
        kind: ScriptKind::Classic,
        mode: ScriptMode::Normal,
        source_kind: ScriptSourceKind::External,
        fetch_metadata: Default::default(),
        source: ScriptSource::External,
        url: script_url.clone(),
        base_url: server.base_url(),
        initiator_url: server.base_url(),
        host_script_handle: None,
        document_referrer_policy: None,
        resource_timing_initiator_url: None,
        source_fetch_timing: None,
    };
    let origin = child_loader.fetch_context().request_origin();
    let request = crate::planning::external_script_request(&script, &origin, None);
    let load = child_loader
        .begin_resource_load(
            &request,
            SubresourceResourceType::Script,
            crate::types::SubresourceRequestInitiatorType::Script,
            None,
        )
        .unwrap();
    let mut network: Vec<_> = vm.take_network_output().into_items().collect();
    for item in &network {
        if let ScriptNetworkOutputItem::SubresourceRequestStarted(request) = item {
            assert_eq!(request.frame_id(), Some("child"));
            assert_eq!(
                request.document_url(),
                child_loader.fetch_context().document_url()
            );
            assert_eq!(request.url(), &script_url);
            assert_eq!(
                request.request_initiator_type(),
                crate::types::SubresourceRequestInitiatorType::Script
            );
        }
    }
    let started: Vec<_> = network
        .iter()
        .filter_map(|item| match item {
            ScriptNetworkOutputItem::SubresourceRequestStarted(request) => Some(request.handle()),
            _ => None,
        })
        .collect();
    assert_eq!(
        started.len(),
        1,
        "ordinary child admission must publish its start before Fetch.enable: {network:?}"
    );
    let original_handle = started[0];
    let client = child_loader.request_client().clone();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
    child_loader.spawn_resource_task(async move {
        let _ = entered_tx.send(());
        release_rx.await.unwrap();
        let outcome = crate::planning::load_external_script_source_outcome(
            &script,
            &origin,
            &client,
            None,
            request,
            Some(load),
        )
        .await;
        let _ = completed_tx.send(outcome);
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), entered_rx)
        .await
        .unwrap()
        .unwrap();
    vm.set_fetch_subresource_interception(SubresourceInterceptionClasses::for_resource_type(
        SubresourceResourceType::Script,
    ));
    release_tx.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match events_rx
                .recv()
                .await
                .expect("native request output remains open")
            {
                ResourceInterceptionEvent::Request { info, pause } => {
                    pause.send_test_decision(
                        info.internal_id,
                        InterceptionPhase::Request,
                        ResourceInterceptionDecision::ContinueRequest {
                            url: None,
                            method: None,
                            body: None,
                            headers: None,
                            intercept_response: false,
                            handle_auth_requests: false,
                        },
                    );
                }
                ResourceInterceptionEvent::Network(_) => {}
                ResourceInterceptionEvent::Continue { event, .. }
                    if matches!(
                        *event,
                        crate::types::PendingSubresourceContinueEvent::Completed { .. }
                    ) =>
                {
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("intercepted load should finish");
    let outcome = completed_rx.await.unwrap();
    assert_eq!(outcome.source_result.as_ref().unwrap(), source);
    network.extend(vm.take_network_output().into_items());
    assert!(
        !network
            .iter()
            .any(|item| matches!(item, ScriptNetworkOutputItem::SubresourceNetworkRecord(_)))
    );
    assert_eq!(
        network
            .iter()
            .filter(|item| matches!(item, ScriptNetworkOutputItem::SubresourceRequestStarted(_)))
            .count(),
        1,
        "one physical request must have one start: {network:?}"
    );
    let terminals: Vec<_> = network
        .iter()
        .filter_map(|item| match item {
            ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => record.request_handle(),
            ScriptNetworkOutputItem::SubresourceBodyFinished(body) => Some(body.handle()),
            _ => None,
        })
        .collect();
    assert_eq!(
        terminals,
        vec![original_handle],
        "the original request must receive exactly one terminal: {network:?}"
    );
    assert_eq!(server.finish_targets().await, vec!["/probe.js"]);
}
