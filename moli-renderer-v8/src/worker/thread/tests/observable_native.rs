use super::*;

#[cfg(feature = "devtools")]
#[tokio::test]
async fn worker_observable_internal_signal_cycles_are_collectible() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "postMessage({});",
            include_str!("../../../../tests/fixtures/observable-signal-gc.js")
        ),
        "https://observable-signal-gc.test/worker.js".into(),
    );
    assert_eq!(recv_post_json(&mut handle).await, r#""ready""#);
    assert!(handle.attach_runtime_inspector_session(None));
    observable_worker_collect_garbage(&handle).await;
    assert_eq!(
        observable_worker_evaluate(
            &handle,
            "observableSignalGc.every(ref => ref.deref() === undefined)"
        )
        .await,
        true
    );
}

#[cfg(feature = "devtools")]
async fn observable_worker_collect_garbage(handle: &WorkerTestHandle) {
    let (tx, rx) = oneshot::channel();
    assert!(
        handle
            .control_handle()
            .inspector_tasks()
            .collect_garbage_for_test(tx)
    );
    timeout(TIMEOUT, rx).await.unwrap().unwrap();
}

#[cfg(feature = "devtools")]
async fn observable_worker_evaluate(
    handle: &WorkerTestHandle,
    expression: &str,
) -> serde_json::Value {
    let (tx, rx) = oneshot::channel();
    let request = serde_json::json!({"id": 1, "method": "Runtime.evaluate", "params": {
        "expression": expression, "returnByValue": true
    }});
    assert!(handle.dispatch_runtime_protocol_message(None, request.to_string(), None, tx));
    let messages = timeout(TIMEOUT, rx).await.unwrap().unwrap().unwrap();
    let response = messages
        .into_iter()
        .map(crate::runtime::RendererRuntimeInspectorMessage::into_v8_inspector_message)
        .find(|message| message["id"] == 1)
        .expect("worker evaluation must return its response");
    assert!(response.get("error").is_none(), "{response}");
    assert!(
        response["result"].get("exceptionDetails").is_none(),
        "{response}"
    );
    response["result"]["result"]["value"].clone()
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn worker_observable_async_iterator_stays_cancellable_across_gc() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "postMessage({});",
            include_str!("../../../../tests/fixtures/observable-iterator-gc.js")
        ),
        "https://observable-iterator-gc.test/worker.js".into(),
    );
    assert_eq!(recv_post_json(&mut handle).await, r#""ready""#);
    assert!(handle.attach_runtime_inspector_session(None));
    observable_worker_collect_garbage(&handle).await;
    let result = observable_worker_evaluate(&handle,
        "observableIteratorGc.live.controller.abort('stop'); [observableIteratorGc.live.closes, observableIteratorGc.abandoned.iterator.deref() === undefined]").await;
    assert_eq!(result, serde_json::json!([1, true]));
    observable_worker_collect_garbage(&handle).await;
    let result = observable_worker_evaluate(
        &handle,
        "observableIteratorGc.live.iterator.deref() === undefined",
    )
    .await;
    assert_eq!(result, true);
}

#[tokio::test]
async fn worker_observable_abort_steps_finish_after_iterator_close_errors() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "postMessage({}); close();",
            include_str!("../../../../tests/fixtures/observable-abort-steps.js")
        ),
        "https://observable-abort-steps.test/worker.js".into(),
    );
    let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result, serde_json::json!({"checks": 10}));
}

#[tokio::test]
async fn worker_observable_core_lifecycle_conversion_brands_and_exceptions() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "postMessage({}); close();",
            include_str!("../../../../tests/fixtures/observable-core.js")
        ),
        "https://observable.test/worker.js".into(),
    );
    let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert!(result["checks"].as_u64().unwrap() >= 65, "{result}");
}

#[tokio::test]
async fn worker_observable_event_target_listener_lifecycle() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "postMessage({}); close();",
            include_str!("../../../../tests/fixtures/observable-event-target.js")
        ),
        "https://observable-events.test/worker.js".into(),
    );
    let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert!(result["checks"].as_u64().unwrap() >= 44, "{result}");
}

#[tokio::test]
async fn worker_observable_from_iterables_promises_cancellation_and_exception_timing() {
    ensure_v8();
    let mut handle = spawn_worker(
        format!(
            "({}).then(value => {{ postMessage(value); close(); }});",
            include_str!("../../../../tests/fixtures/observable-from.js")
        ),
        "https://observable-from.test/worker.js".into(),
    );
    let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_str(&expect_post_json(message)).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert!(result["checks"].as_u64().unwrap() >= 80, "{result}");
}
