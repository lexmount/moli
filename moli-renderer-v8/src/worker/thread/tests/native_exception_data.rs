use super::*;

#[tokio::test]
async fn worker_exception_data_has_no_invented_failure_stack() {
    ensure_v8();
    for kind in [WorkerScriptKind::Classic, WorkerScriptKind::Module] {
        let source = format!(
            "{}\npostMessage(domExceptionStackBoundariesProbe(globalThis)); close();",
            include_str!("../../../../tests/fixtures/dom-exception-stack-boundaries.js"),
        );
        let mut handle = spawn_worker_with_request_client_and_kind(
            source,
            "https://exception-data.test/worker.js".to_owned(),
            worker_test_request_client(),
            kind,
        );
        let actual: serde_json::Value =
            serde_json::from_str(&recv_post_json(&mut handle).await).unwrap();
        assert_eq!(
            actual["failures"],
            serde_json::json!([]),
            "{kind:?}: {actual}"
        );
        assert_eq!(
            actual["rows"].as_array().unwrap().len(),
            28,
            "{kind:?}: {actual}"
        );
    }
}

#[tokio::test]
async fn websocket_error_messages_preserve_utf16_code_units_in_workers() {
    ensure_v8();
    let probe = include_str!("../../../../tests/fixtures/websocket-error-message-utf16.js");
    let mut handle = spawn_worker(
        format!("{probe}\npostMessage(websocketErrorMessageUtf16Probe(globalThis));close();"),
        "https://websocket-conversion.test/worker.js".into(),
    );
    let message = timeout(TIMEOUT, handle.recv()).await.unwrap().unwrap();
    assert_eq!(expect_post_json(message), r#""ok""#);
}
