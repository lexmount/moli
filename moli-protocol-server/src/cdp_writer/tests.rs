use std::time::Duration;

use serde_json::json;

use super::*;

fn test_sink() -> (
    CdpSocketSink,
    mpsc::Receiver<SocketWriterCommand>,
    tokio::sync::watch::Receiver<bool>,
) {
    test_sink_with_limits(
        1,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    )
}

fn test_sink_with_limits(
    queue_capacity: usize,
    max_pending_bytes: usize,
    max_message_bytes: usize,
) -> (
    CdpSocketSink,
    mpsc::Receiver<SocketWriterCommand>,
    tokio::sync::watch::Receiver<bool>,
) {
    let (output_tx, output_rx) = mpsc::channel(queue_capacity);
    let (close_tx, close_rx) = tokio::sync::watch::channel(false);
    (
        CdpSocketSink {
            output_tx,
            close_tx,
            pending_byte_budget: PendingByteBudget::new(max_pending_bytes),
            max_message_bytes,
        },
        output_rx,
        close_rx,
    )
}

#[test]
fn page_sink_overflow_requests_frontend_close_without_waiting() {
    let (sink, _output_rx, close_rx) = test_sink();
    assert!(sink.enqueue_owned_message(json!({ "id": 1, "result": {} })));
    assert!(!sink.enqueue_owned_message(json!({ "id": 2, "result": {} })));
    assert!(*close_rx.borrow());
}

#[tokio::test]
async fn queue_overflow_finishes_only_the_affected_writer() {
    let (slow, slow_finished) = spawn_socket_sink_with_limits(
        futures_util::sink::drain(),
        1,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    );
    let (healthy, healthy_finished) = spawn_socket_sink(futures_util::sink::drain());

    assert!(slow.enqueue_owned_message(json!({"id": 1, "result": {}})));
    assert!(!slow.enqueue_owned_message(json!({"id": 2, "result": {}})));
    tokio::time::timeout(Duration::from_secs(2), async {
        let _ = slow_finished.await.expect("overflowing writer finishes");

        assert!(healthy.enqueue_owned_message(json!({"id": 3, "result": {}})));
        assert!(healthy.flush().await);
        healthy.close_after_flush();
        let _ = healthy_finished
            .await
            .expect("healthy writer flushes and finishes");
    })
    .await
    .expect("both writers finish within their deadline");
}

#[test]
fn graceful_close_is_queued_after_existing_output() {
    let (sink, mut output_rx, close_rx) = test_sink_with_limits(
        2,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    );
    assert!(sink.enqueue_owned_message(json!({ "id": 1, "result": {} })));

    sink.close_after_flush();

    assert!(!*close_rx.borrow());
    assert!(matches!(
        output_rx.try_recv(),
        Ok(SocketWriterCommand::Output(_))
    ));
    assert!(matches!(
        output_rx.try_recv(),
        Ok(SocketWriterCommand::CloseAfterFlush)
    ));
}

#[tokio::test]
async fn flush_confirmation_is_ordered_after_output_and_propagates_failure() {
    let (sink, mut output_rx, _close_rx) = test_sink_with_limits(
        2,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    );
    assert!(sink.enqueue_owned_message(json!({"id": 1, "result": {}})));
    let pending = tokio::spawn(async move { sink.flush().await });
    assert!(matches!(
        output_rx.recv().await,
        Some(SocketWriterCommand::Output(_))
    ));
    let Some(SocketWriterCommand::Flush(completed)) = output_rx.recv().await else {
        panic!("flush must be queued after preceding output");
    };
    assert!(
        !pending.is_finished(),
        "queue admission is not a flush confirmation"
    );
    completed
        .send(false)
        .expect("flush waiter remains attached");
    assert!(!pending.await.expect("flush task"));
}

#[test]
fn pending_byte_budget_closes_only_the_overflowing_sink() {
    let message = json!({ "id": 1, "result": { "value": "bounded" } });
    let message_bytes = to_string_with_limit(&message, usize::MAX)
        .expect("serialize test message")
        .len();
    let (sink, output_rx, close_rx) = test_sink_with_limits(2, message_bytes, message_bytes);

    assert!(sink.enqueue_owned_message(message.clone()));
    assert_eq!(sink.pending_byte_budget.current(), message_bytes);
    assert!(!sink.enqueue_owned_message(message));
    assert!(*close_rx.borrow());
    assert_eq!(sink.pending_byte_budget.current(), message_bytes);

    drop(output_rx);
    assert_eq!(sink.pending_byte_budget.current(), 0);
}

#[test]
fn oversized_single_message_is_rejected_before_queue_allocation() {
    let message = json!({ "id": 1, "result": { "value": "too-large" } });
    let message_bytes = serde_json::to_string(&message)
        .expect("serialize test message")
        .len();
    let (sink, mut output_rx, close_rx) =
        test_sink_with_limits(1, message_bytes, message_bytes - 1);

    assert!(!sink.enqueue_owned_message(message));
    assert!(output_rx.try_recv().is_err());
    assert_eq!(sink.pending_byte_budget.current(), 0);
    assert!(*close_rx.borrow());
}

#[test]
fn owned_outer_html_response_reuses_the_html_allocation() {
    for id in [json!(7), json!(-9999), json!(i64::MIN), json!(u64::MAX)] {
        let mut outer_html = String::with_capacity(256);
        outer_html.push_str("<main title=\"quoted\">line 1\\line 2\n中文</main>");
        let outer_html_pointer = outer_html.as_ptr();
        let expected = json!({
            "id": id,
            "result": { "outerHTML": outer_html },
            "sessionId": "child-\"session",
        });
        let mut message = expected.clone();
        message["result"]["outerHTML"] = Value::String(outer_html);
        let (sink, mut output_rx, close_rx) = test_sink();

        assert!(sink.enqueue_owned_message(message));
        let SocketWriterCommand::Output(envelope) = output_rx
            .try_recv()
            .expect("owned outerHTML response should be queued")
        else {
            panic!("owned outerHTML response queued a close command");
        };

        assert_eq!(envelope.message.as_ptr(), outer_html_pointer, "id {id}");
        assert_eq!(
            serde_json::from_str::<Value>(&envelope.message).expect("queued response JSON"),
            expected
        );
        assert!(!*close_rx.borrow());
    }
}

#[test]
fn owned_outer_html_response_without_session_matches_generic_json() {
    let message = json!({
        "id": 8,
        "result": { "outerHTML": "<body>no session</body>" },
    });
    let expected = serde_json::to_string(&message).expect("generic response JSON");
    let (sink, mut output_rx, close_rx) = test_sink();

    assert!(sink.enqueue_owned_message(message));
    let SocketWriterCommand::Output(envelope) = output_rx
        .try_recv()
        .expect("outerHTML response should be queued")
    else {
        panic!("outerHTML response queued a close command");
    };

    assert_eq!(envelope.message, expected);
    assert!(!*close_rx.borrow());
}

#[test]
fn oversized_owned_outer_html_response_is_rejected() {
    let message = json!({
        "id": 8,
        "result": { "outerHTML": "<body title=\"quoted\">large</body>" },
    });
    let message_bytes = serde_json::to_string(&message)
        .expect("serialize outerHTML response")
        .len();
    let (sink, mut output_rx, close_rx) =
        test_sink_with_limits(1, message_bytes, message_bytes - 1);

    assert!(!sink.enqueue_owned_message(message));
    assert!(output_rx.try_recv().is_err());
    assert_eq!(sink.pending_byte_budget.current(), 0);
    assert!(*close_rx.borrow());
}

#[test]
fn owned_non_outer_html_message_uses_the_generic_serializer() {
    let message = json!({
        "id": 9,
        "result": { "value": "ordinary" },
        "sessionId": "child-session",
    });
    let expected = serde_json::to_string(&message).expect("generic response JSON");
    let (sink, mut output_rx, close_rx) = test_sink();

    assert!(sink.enqueue_owned_message(message));
    let SocketWriterCommand::Output(envelope) = output_rx
        .try_recv()
        .expect("generic response should be queued")
    else {
        panic!("generic response queued a close command");
    };

    assert_eq!(envelope.message, expected);
    assert!(!*close_rx.borrow());
}

#[test]
fn raw_inspector_output_preserves_utf16_and_enforces_exact_wire_byte_limits() {
    let body = format!(r#"{{"value":"{}\ud800"}}"#, "a".repeat(8192));
    let mut message =
        InspectorJson::from_slice(format!(r#"{{"id":7,"result":{body}}}"#).as_bytes()).unwrap();
    message.set_id(u64::MAX);
    message.set_session_id(Some("SID-\""));
    let expected = message.to_string();
    let (sink, mut output, close) = test_sink_with_limits(2, expected.len(), expected.len());
    assert!(sink.enqueue_owned_message(message.clone()));
    assert!(!message.is_materialized());
    let SocketWriterCommand::Output(envelope) = output.try_recv().unwrap() else {
        panic!("expected output")
    };
    assert_eq!(envelope.message, expected);
    assert!(envelope.message.contains(&body));
    assert!(!*close.borrow());
    assert!(
        !sink.enqueue_owned_message(message.clone()),
        "the first output still reserves the exact byte budget"
    );
    drop(envelope);
    let (sink, _output, close) = test_sink_with_limits(2, expected.len(), expected.len() - 1);
    assert!(!sink.enqueue_owned_message(message.clone()));
    assert!(*close.borrow());
    assert!(!message.is_materialized());
}

#[test]
fn raw_utf16_serialization_obeys_the_same_exact_wire_byte_limit() {
    let raw =
        r#"{"id":7,"result":{"result":{"value":"\ud800","nested":{"\udc00":"literal \\ud800"}}}}"#;
    let message = moli_inspector_json::InspectorJson::from_slice((raw).as_bytes()).unwrap();
    let text = serialize_owned_message_with_limit(message.clone(), usize::MAX).unwrap();
    assert!(text.contains(r#""value":"\ud800""#));
    assert!(text.contains(r#""\udc00":"literal \\ud800""#));
    assert_eq!(
        serialize_owned_message_with_limit(message.clone(), text.len()).unwrap(),
        text
    );
    assert!(matches!(
        serialize_owned_message_with_limit(message.clone(), text.len() - 1),
        Err(BoundedJsonError::LimitExceeded { .. })
    ));
    assert!(
        message.retained_bytes(|_| panic!("raw payload must use raw accounting")) >= text.len()
    );
}

#[test]
fn overlapping_uploads_keep_original_entries_while_the_frontend_is_stalled() {
    // Four buffered events use ~73 MiB with escaped text and base64, but all
    // four original entries fit when we omit the last copy of the text.
    let (sink, mut rx, close) = test_sink_with_limits(
        5,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    );
    let size: usize = 5 * 1024 * 1024 / 2;
    let entry = moli_base64::encode(vec![0; size]);
    for id in ["a", "b"] {
        for method in ["Network.requestWillBeSent", "Fetch.requestPaused"] {
            assert!(sink.enqueue_owned_message(json!({"method":method,"params":{
                "requestId":id, "request":{"hasPostData": true, "postData":"\0".repeat(size),
                "postDataEntries":[{"bytes":entry}]}
            }})));
        }
    }
    assert!(sink.enqueue_owned_message(json!({"id":1,"result":{}})));
    assert!(!*close.borrow());
    assert!(sink.pending_byte_budget.current() <= DEFAULT_MAX_PENDING_WRITER_BYTES);
    for i in 0..4 {
        let SocketWriterCommand::Output(event) = rx.try_recv().unwrap() else {
            panic!()
        };
        let msg: Value = serde_json::from_str(&event.message).unwrap();
        let request = &msg["params"]["request"];
        assert_eq!(request["hasPostData"], true);
        assert_eq!(
            request["postDataEntries"][0]["bytes"].as_str(),
            Some(entry.as_str())
        );
        assert_eq!(request.get("postData").is_some(), i < 3);
    }
    drop(rx);
    assert_eq!(sink.pending_byte_budget.current(), 0);
}

#[test]
fn only_optional_upload_fields_can_be_dropped_even_on_nonflat_sessions() {
    let (sink, mut rx, close) = test_sink_with_limits(3, 1024, 512);
    let event = json!({"method":"Fetch.requestPaused","params":{"requestId":"a",
        "request":{"method":"POST","hasPostData":true,"postData":"x".repeat(512),
        "postDataEntries":[{"bytes":"Y".repeat(600)}]}}});
    let wrap = |event: &Value| {
        json!({"method":"Target.receivedMessageFromTarget",
        "params":{"sessionId":"inner","message":event.to_string()}})
    };
    assert!(sink.enqueue_owned_message(wrap(&event)));
    let SocketWriterCommand::Output(output) = rx.try_recv().unwrap() else {
        panic!()
    };
    let outer: Value = serde_json::from_str(&output.message).unwrap();
    let inner: Value = serde_json::from_str(outer["params"]["message"].as_str().unwrap()).unwrap();
    assert_eq!(
        inner["params"]["request"],
        json!({"method":"POST","hasPostData":true})
    );
    assert_eq!(inner["params"]["requestId"], "a");
    assert!(!*close.borrow());
    let mut unrelated = event;
    unrelated["method"] = json!("Other.event");
    assert!(!sink.enqueue_owned_message(wrap(&unrelated)));
    assert!(*close.borrow());
}
