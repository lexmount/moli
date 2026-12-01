use super::*;
use serde_json::json;

#[tokio::test]
async fn worker_inspector_deep_serializes_native_platform_objects_as_opaque() {
    ensure_v8();
    let mut worker = spawn_worker(
        "postMessage('ready')".into(),
        "https://worker.test/probe.js".into(),
    );
    assert_eq!(
        expect_post_json(timeout(TIMEOUT, worker.recv()).await.unwrap().unwrap()),
        "\"ready\""
    );
    let session = "native-platform-probe";
    assert!(worker.attach_runtime_inspector_session(Some(session.into())));
    let (dispatched, dispatch) = oneshot::channel();
    let (response, completed) = oneshot::channel();
    assert!(worker.dispatch_runtime_protocol_message(
        Some(session.into()),
        json!({
            "id": 1, "method": "Runtime.evaluate", "params": {
                "expression": r#"(() => {
                    const event = new Event('probe');
                    Object.defineProperty(event, 'probe', {enumerable: true, get() { throw Error('author getter'); }});
                    return [event, new Proxy(event, {}), {probe: 1}];
                })()"#,
                "serializationOptions": {"serialization": "deep", "maxDepth": 2},
            },
        }).to_string(),
        Some(crate::runtime::RendererRuntimeInspectorResponseSender::new(1, response)),
        dispatched,
    ));
    timeout(TIMEOUT, dispatch).await.unwrap().unwrap().unwrap();
    let completed = timeout(TIMEOUT, completed).await.unwrap().unwrap();
    let reply = completed.output.into_protocol_response(1).unwrap();
    assert_eq!(
        reply["result"]["result"]["deepSerializedValue"],
        json!({
            "type": "array", "value": [
                {"type": "platformobject"},
                {"type": "proxy"},
                {"type": "object", "value": [["probe", {"type": "number", "value": 1}]]},
            ],
        }),
        "{reply}"
    );
}
