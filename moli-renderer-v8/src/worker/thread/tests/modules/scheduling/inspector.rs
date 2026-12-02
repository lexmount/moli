use super::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

const SESSION: &str = "worker-module-owner";

async fn command(handle: &WorkerHandle, id: i32, method: &str, params: Value) -> Value {
    let (response_tx, response_rx) = oneshot::channel();
    let (deferred_tx, deferred_rx) = oneshot::channel();
    assert!(handle.dispatch_runtime_protocol_message(
        Some(SESSION.into()),
        json!({"id": id, "method": method, "params": params}).to_string(),
        Some(crate::runtime::RendererRuntimeInspectorResponseSender::new(
            id,
            deferred_tx
        )),
        response_tx,
    ));
    timeout(TIMEOUT, response_rx)
        .await
        .expect("Inspector dispatch must finish")
        .expect("Inspector dispatch channel must remain open")
        .expect("Inspector command must succeed");
    // Asynchronous command responses require the registered callback; the
    // notification stream deliberately drops unregistered stale responses.
    timeout(TIMEOUT, deferred_rx)
        .await
        .expect("Inspector response must finish without another command")
        .expect("Inspector response channel must remain open")
        .output
        .protocol_response(id)
        .expect("Inspector response must match this command")
        .clone()
}

async fn inspector_post(handle: &mut WorkerHandle) -> String {
    timeout(TIMEOUT, async {
        loop {
            match handle
                .recv()
                .await
                .expect("Inspector worker must stay alive")
            {
                WorkerToParentMessage::Post(payload) => return stringify_payload(&payload),
                WorkerToParentMessage::RuntimeInspectorMessages(_)
                | WorkerToParentMessage::SubresourceNetwork(_)
                | WorkerToParentMessage::PendingSubresourceFetch(_)
                | WorkerToParentMessage::SubresourceContinue(_) => {}
                other => panic!("unexpected Inspector worker output: {other:?}"),
            }
        }
    })
    .await
    .expect("worker must deliver its application message")
}

#[tokio::test]
async fn worker_module_owner_inspector_awaits_import_without_followup_commands() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let mut handle = server.worker("postMessage('ready');".into(), WorkerScriptKind::Classic);
    assert_eq!(recv_post_json(&mut handle).await, r#""ready""#);
    assert!(handle.attach_runtime_inspector_session(Some(SESSION.into())));
    let enabled = command(&handle, 1, "Runtime.enable", json!({})).await;
    assert!(enabled.get("result").is_some());

    let evaluation = command(
        &handle,
        2,
        "Runtime.evaluate",
        json!({
            "expression": "import('./entry.mjs').then(module => module.value)",
            "awaitPromise": true,
            "returnByValue": true,
        }),
    );
    let modules = async {
        server.respond(
            "/worker/entry.mjs", "200 OK", "text/javascript",
            "const dependency = await import('./dependency.mjs'); export const value = dependency.value;",
        ).await;
        server
            .respond(
                "/worker/dependency.mjs",
                "200 OK",
                "text/javascript",
                "export const value = 42;",
            )
            .await;
    };
    let (reply, ()) = tokio::join!(evaluation, modules);
    assert_eq!(reply["result"]["result"]["value"], 42, "{reply}");
    handle.terminate_and_join();
    server.assert_no_more_requests();
}

#[tokio::test]
async fn worker_module_owner_pre_bootstrap_pause_preserves_initial_import_progress() {
    ensure_v8();
    let mut server = ModuleSourceServer::start().await;
    let (bootstrap_tx, mut bootstrap_rx) = mpsc::unbounded_channel();
    let mut handle = spawn_test_worker_with_options(
        WorkerSpawnOptions::new(
            "postMessage('bootstrapped');".into(),
            format!("{}/worker/main.js", server.url),
        )
        .with_bootstrap_completion_sender(bootstrap_tx)
        .with_pause_evaluation_until_debugger(true),
    );
    assert!(handle.attach_runtime_inspector_session(Some(SESSION.into())));
    let enabled = command(&handle, 1, "Runtime.enable", json!({})).await;
    assert!(enabled.get("result").is_some());
    let expression = r#"
        for (let i = 0; i < 1000; i++) import('./held.mjs');
        import('./entry.mjs').then(module => postMessage(['imported', module.value]));
        'queued'
    "#;
    let reply = command(
        &handle,
        2,
        "Runtime.evaluate",
        json!({"expression": expression, "returnByValue": true}),
    )
    .await;
    assert_eq!(reply["result"]["result"]["value"], "queued", "{reply}");
    // Both fetches can start before bootstrap, including the import queued
    // after the old batch limit. The earlier imports share a pending fetch.
    let (_held, entry) = server
        .request_pair("/worker/held.mjs", "/worker/entry.mjs")
        .await;
    assert!(matches!(
        bootstrap_rx.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    ModuleSourceServer::write(
        entry,
        "200 OK",
        "text/javascript",
        "export const value = 42;",
    )
    .await;
    assert!(handle.start_evaluation());
    timeout(TIMEOUT, bootstrap_rx.recv())
        .await
        .unwrap()
        .unwrap()
        .result
        .unwrap();
    assert_eq!(inspector_post(&mut handle).await, r#""bootstrapped""#);
    assert_eq!(inspector_post(&mut handle).await, r#"["imported",42]"#);
    handle.terminate_and_join();
    server.assert_no_more_requests();
}
