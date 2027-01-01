use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) type CdpSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn attach_fetch_handler(
    endpoint: &str,
    target_id: &str,
    params: serde_json::Value,
) -> (CdpSocket, String) {
    let (mut socket, _) = connect_async(endpoint).await.unwrap();
    let attached = send_cdp_command(
        &mut socket,
        1,
        "Target.attachToTarget",
        None,
        json!({"targetId": target_id, "flatten": true}),
    )
    .await;
    let session_id = attached.last().unwrap()["result"]["sessionId"]
        .as_str()
        .expect("Fetch handler attachment")
        .to_owned();
    let enabled = send_cdp_command(&mut socket, 2, "Fetch.enable", Some(&session_id), params).await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}), "{enabled:?}");
    (socket, session_id)
}

async fn detach_fetch_handler(socket: &mut CdpSocket, id: u64, session_id: &str) {
    let detached = send_cdp_command(
        socket,
        id,
        "Target.detachFromTarget",
        None,
        json!({"sessionId": session_id}),
    )
    .await;
    assert_eq!(
        detached.last().unwrap()["result"],
        json!({}),
        "{detached:?}"
    );
}

#[derive(Clone, Copy)]
enum PausedBody {
    Untouched,
    Materialized,
    Reading { disconnect: bool },
    StreamTaken,
}

#[tokio::test]
async fn websocket_cdp_detach_releases_untouched_document_response() {
    verify_response_pause_removal(PausedBody::Untouched).await;
}

#[tokio::test]
async fn websocket_cdp_disable_releases_materialized_document_response() {
    verify_response_pause_removal(PausedBody::Materialized).await;
}

#[tokio::test]
async fn websocket_cdp_pending_document_body_read_survives_handler_removal() {
    for disconnect in [false, true] {
        verify_response_pause_removal(PausedBody::Reading { disconnect }).await;
    }
}

#[tokio::test]
async fn websocket_cdp_detach_cancels_navigating_document_after_stream_eof() {
    verify_response_pause_removal(PausedBody::StreamTaken).await;
}

async fn verify_response_pause_removal(body: PausedBody) {
    let release_tail = Arc::new(tokio::sync::Notify::new());
    let (fixture_addr, fixture_server) =
        spawn_response_stage_streaming_document_fixture_server(Arc::clone(&release_tail)).await;
    let url = format!("http://{fixture_addr}/page");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let enabled = send_cdp_command(
        &mut driver,
        4,
        "Network.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));
    let page_enabled = send_cdp_command(
        &mut driver,
        5,
        "Page.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(page_enabled.last().unwrap()["result"], json!({}));
    let (mut interceptor, handler) = attach_fetch_handler(
        &endpoint,
        &target.target_id,
        json!({"patterns": [{"urlPattern": "*page", "requestStage": "Response"}]}),
    )
    .await;

    send_cdp_command_without_wait(
        &mut driver,
        6,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": url}),
    )
    .await;
    let paused = recv_until_match(&mut interceptor, |message| {
        message["method"] == "Fetch.requestPaused"
            && message["sessionId"] == handler
            && message["params"]["request"]["url"] == url
    })
    .await;
    let pause = &paused.last().unwrap()["params"];
    assert_eq!(pause["responseStatusCode"], 200);
    let request_id = &pause["requestId"];
    let network_id = &pause["networkId"];
    assert!(
        request_id.is_string() && network_id.is_string(),
        "{paused:?}"
    );

    match body {
        PausedBody::Untouched => {
            detach_fetch_handler(&mut interceptor, 3, &handler).await;
            release_tail.notify_one();
        }
        PausedBody::Materialized => {
            release_tail.notify_one();
            let read = send_cdp_command(
                &mut interceptor,
                3,
                "Fetch.getResponseBody",
                Some(&handler),
                json!({"requestId": request_id}),
            )
            .await;
            let response = &read.last().unwrap()["result"];
            assert_eq!(response["base64Encoded"], true, "{read:?}");
            let decoded = BASE64_STANDARD
                .decode(response["body"].as_str().unwrap())
                .unwrap();
            assert!(String::from_utf8_lossy(&decoded).contains("head tail</main>"));
            let disabled = send_cdp_command(
                &mut interceptor,
                4,
                "Fetch.disable",
                Some(&handler),
                json!({}),
            )
            .await;
            assert_eq!(
                disabled.last().unwrap()["result"],
                json!({}),
                "{disabled:?}"
            );
        }
        PausedBody::Reading { disconnect } => {
            send_cdp_command_without_wait(
                &mut interceptor,
                3,
                "Fetch.getResponseBody",
                Some(&handler),
                json!({"requestId": request_id}),
            )
            .await;
            let barrier =
                send_cdp_command(&mut interceptor, 4, "Browser.getVersion", None, json!({})).await;
            assert!(
                barrier.iter().all(|message| message["id"] != 3),
                "{barrier:?}"
            );
            if disconnect {
                super::navigation_and_load_progress::close_navigation_socket(&mut interceptor)
                    .await;
                release_tail.notify_one();
            } else {
                for (id, method) in [(5, "Fetch.disable"), (6, "Fetch.enable")] {
                    let reply =
                        send_cdp_command(&mut interceptor, id, method, Some(&handler), json!({}))
                            .await;
                    assert_eq!(reply.last().unwrap()["result"], json!({}), "{reply:?}");
                    assert!(reply.iter().all(|message| message["id"] != 3), "{reply:?}");
                }
                let stale = send_cdp_command(
                    &mut interceptor,
                    7,
                    "Fetch.continueResponse",
                    Some(&handler),
                    json!({"requestId": request_id}),
                )
                .await;
                assert_eq!(
                    stale.last().unwrap()["error"]["message"],
                    "RequestNotFound",
                    "{stale:?}"
                );
                release_tail.notify_one();
                let messages = recv_until_id(&mut interceptor, 3).await;
                let read = messages.last().unwrap();
                assert_eq!(read["sessionId"], handler);
                let response = &read["result"];
                assert_eq!(response["base64Encoded"], true, "{messages:?}");
                let decoded = BASE64_STANDARD
                    .decode(response["body"].as_str().unwrap())
                    .unwrap();
                assert!(String::from_utf8_lossy(&decoded).contains("head tail</main>"));
            }
        }
        PausedBody::StreamTaken => {
            let opened = send_cdp_command(
                &mut interceptor,
                3,
                "Fetch.takeResponseBodyAsStream",
                Some(&handler),
                json!({"requestId": request_id}),
            )
            .await;
            let handle = &opened.last().unwrap()["result"]["stream"];
            assert!(handle.is_string(), "{opened:?}");
            release_tail.notify_one();
            let read = send_cdp_command(
                &mut interceptor,
                4,
                "IO.read",
                Some(&handler),
                json!({"handle": handle}),
            )
            .await;
            assert_eq!(read.last().unwrap()["result"]["eof"], true, "{read:?}");
            for (id, method, params) in [
                (
                    5,
                    "Fetch.continueResponse",
                    json!({"requestId": request_id}),
                ),
                (
                    6,
                    "Fetch.fulfillRequest",
                    json!({"requestId": request_id, "responseCode": 200}),
                ),
            ] {
                let rejected =
                    send_cdp_command(&mut interceptor, id, method, Some(&handler), params).await;
                assert!(
                    rejected.last().unwrap()["error"]["message"].is_string(),
                    "{method} must require a replacement body after EOF: {rejected:?}"
                );
            }
            detach_fetch_handler(&mut interceptor, 7, &handler).await;
        }
    }

    let mut replied = false;
    let mut finished = false;
    // Network.loadingFinished can precede the parser consuming the tail.
    // A cancelled navigation has no successful document to wait for.
    let mut parsed = matches!(body, PausedBody::StreamTaken);
    let observed = recv_until_match(&mut driver, |message| {
        replied |= message["id"] == 6;
        finished |= matches!(
            message["method"].as_str(),
            Some("Network.loadingFinished" | "Network.loadingFailed")
        ) && message["params"]["requestId"] == *network_id;
        parsed |= message["method"] == "Page.domContentEventFired"
            && message["sessionId"] == target.session_id;
        replied && finished && parsed
    })
    .await;
    let reply = observed.iter().find(|message| message["id"] == 6).unwrap();
    assert_eq!(reply["sessionId"], target.session_id);
    let terminal: Vec<_> = observed
        .iter()
        .filter(|message| {
            matches!(
                message["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && message["params"]["requestId"] == *network_id
        })
        .collect();
    assert_eq!(terminal.len(), 1, "{observed:?}");
    let expected_error = match body {
        PausedBody::StreamTaken => Some("Target detached"),
        _ => None,
    };
    if let Some(error) = expected_error {
        assert_eq!(
            terminal[0]["method"], "Network.loadingFailed",
            "{observed:?}"
        );
        assert_eq!(reply["error"]["message"], error, "{observed:?}");
    } else {
        assert_eq!(
            terminal[0]["method"], "Network.loadingFinished",
            "{observed:?}"
        );
        assert!(reply["result"].get("errorText").is_none(), "{observed:?}");
        assert_eq!(
            cdp_runtime_evaluate_string(
                &mut driver,
                &target.session_id,
                7,
                "document.querySelector('#head').textContent",
            )
            .await,
            "head tail"
        );
    }
    let _ = interceptor.close(None).await;
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_auth_handler_removal_forwards_challenge_then_uses_default() {
    let requests = Arc::new(AtomicUsize::new(0));
    let fixture = Router::new().route(
        "/auth",
        get({
            let requests = Arc::clone(&requests);
            move || async move {
                requests.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::UNAUTHORIZED,
                    [("www-authenticate", "Basic realm=\"held-auth\"")],
                    axum::response::Html("<!doctype html><main>original challenge</main>"),
                )
            }
        }),
    );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "navigation-auth-handler-removal");
    let url = format!("http://{fixture_addr}/auth");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let enabled = send_cdp_command(
        &mut driver,
        4,
        "Network.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));
    let auth = json!({"patterns": [{"urlPattern": "*unmatched"}], "handleAuthRequests": true});
    let (mut first, first_handler) =
        attach_fetch_handler(&endpoint, &target.target_id, auth.clone()).await;
    let (mut second, second_handler) =
        attach_fetch_handler(&endpoint, &target.target_id, auth).await;
    send_cdp_command_without_wait(
        &mut driver,
        6,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": url}),
    )
    .await;
    let initial = recv_until_match(&mut first, |message| {
        message["method"] == "Fetch.authRequired" && message["sessionId"] == first_handler
    })
    .await;
    let original = &initial.last().unwrap()["params"];
    assert_eq!(original["authChallenge"]["source"], "Server");
    assert_eq!(original["authChallenge"]["realm"], "held-auth");

    detach_fetch_handler(&mut first, 3, &first_handler).await;
    let forwarded = recv_until_match(&mut second, |message| {
        message["method"] == "Fetch.authRequired" && message["sessionId"] == second_handler
    })
    .await;
    let challenge = &forwarded.last().unwrap()["params"];
    assert_eq!(challenge["authChallenge"], original["authChallenge"]);
    assert_eq!(challenge["request"], original["request"]);
    assert_ne!(challenge["requestId"], original["requestId"]);
    let disabled = send_cdp_command(
        &mut second,
        3,
        "Fetch.disable",
        Some(&second_handler),
        json!({}),
    )
    .await;
    assert_eq!(
        disabled.last().unwrap()["result"],
        json!({}),
        "{disabled:?}"
    );

    let mut replied = false;
    let mut network_id = None;
    let mut finished = false;
    let observed = recv_until_match(&mut driver, |message| {
        if message["method"] == "Network.responseReceived"
            && message["params"]["response"]["url"] == url
        {
            assert_eq!(message["params"]["response"]["status"], 401);
            network_id = message["params"]["requestId"].as_str().map(str::to_owned);
        }
        replied |= message["id"] == 6;
        finished |= message["method"] == "Network.loadingFailed"
            && network_id
                .as_deref()
                .is_some_and(|id| message["params"]["requestId"] == id);
        replied && finished
    })
    .await;
    let reply = observed.iter().find(|message| message["id"] == 6).unwrap();
    assert_eq!(reply["sessionId"], target.session_id);
    let error = "net::ERR_INVALID_AUTH_CREDENTIALS";
    assert_eq!(reply["result"]["errorText"], error, "{observed:?}");
    let terminals: Vec<_> = observed
        .iter()
        .filter(|message| {
            matches!(
                message["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && message["params"]["requestId"].as_str() == network_id.as_deref()
        })
        .collect();
    assert_eq!(terminals.len(), 1, "{observed:?}");
    assert_eq!(terminals[0]["params"]["errorText"], error, "{observed:?}");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let _ = first.close(None).await;
    let _ = second.close(None).await;
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DocumentResponseDecision {
    Modify,
    FulfillHeadersOnly,
    FulfillEmptyBody,
    Replace,
    FulfillRequest,
    DisableWhileReading,
    ReplaceNextRegistration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TruncatedBodyDecision {
    DisableDuringRead,
    DisableAfterRead,
    Continue,
    Fulfill,
}

#[tokio::test]
async fn websocket_cdp_truncated_document_body_stays_failed_until_replaced() {
    for decision in [
        TruncatedBodyDecision::DisableDuringRead,
        TruncatedBodyDecision::DisableAfterRead,
        TruncatedBodyDecision::Continue,
        TruncatedBodyDecision::Fulfill,
    ] {
        verify_truncated_document_body(decision).await;
    }
}

async fn verify_truncated_document_body(decision: TruncatedBodyDecision) {
    let cut = Arc::new(tokio::sync::Notify::new());
    let (fixture_addr, fixture_server) =
        spawn_response_stage_document_fixture_with_tail(cut.clone(), None, false).await;
    let url = format!("http://{fixture_addr}/page");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let enabled = send_cdp_command(
        &mut driver,
        3,
        "Network.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));
    let enabled = send_cdp_command(
        &mut driver,
        10,
        "Page.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));
    let (mut handler, session_id) = attach_fetch_handler(
        &endpoint,
        &target.target_id,
        json!({"patterns": [{"urlPattern": "*page", "requestStage": "Response"}]}),
    )
    .await;
    send_cdp_command_without_wait(
        &mut driver,
        4,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": url}),
    )
    .await;
    let pause = recv_until_match(&mut handler, |message| {
        message["method"] == "Fetch.requestPaused"
            && message["sessionId"] == session_id
            && message["params"]["request"]["url"] == url
    })
    .await;
    let pause = &pause.last().unwrap()["params"];
    let request_id = &pause["requestId"];
    let network_id = &pause["networkId"];
    send_cdp_command_without_wait(
        &mut handler,
        3,
        "Fetch.getResponseBody",
        Some(&session_id),
        json!({"requestId": request_id}),
    )
    .await;
    let barrier = send_cdp_command(&mut handler, 4, "Browser.getVersion", None, json!({})).await;
    assert!(
        barrier.iter().all(|message| message["id"] != 3),
        "{barrier:?}"
    );
    if decision == TruncatedBodyDecision::DisableDuringRead {
        let disabled = send_cdp_command(
            &mut handler,
            5,
            "Fetch.disable",
            Some(&session_id),
            json!({}),
        )
        .await;
        assert_eq!(
            disabled.last().unwrap()["result"],
            json!({}),
            "{disabled:?}"
        );
        assert!(
            disabled.iter().all(|message| message["id"] != 3),
            "{disabled:?}"
        );
    }
    cut.notify_one();
    let read = recv_until_id(&mut handler, 3).await;
    let error = read.last().unwrap()["error"]["message"]
        .as_str()
        .expect("truncated body read fails");
    assert!(
        error.contains("failed to read page body from stream"),
        "{read:?}"
    );

    let follow_up = match decision {
        TruncatedBodyDecision::DisableDuringRead => None,
        TruncatedBodyDecision::DisableAfterRead => {
            for (id, method) in [
                (6, "Fetch.getResponseBody"),
                (7, "Fetch.takeResponseBodyAsStream"),
            ] {
                let retry = send_cdp_command(
                    &mut handler,
                    id,
                    method,
                    Some(&session_id),
                    json!({"requestId": request_id}),
                )
                .await;
                assert_eq!(
                    retry.last().unwrap()["error"]["message"],
                    error,
                    "{retry:?}"
                );
            }
            Some(("Fetch.disable", json!({})))
        }
        TruncatedBodyDecision::Continue => {
            Some(("Fetch.continueResponse", json!({"requestId": request_id})))
        }
        TruncatedBodyDecision::Fulfill => {
            let omitted_body = send_cdp_command(
                &mut handler,
                6,
                "Fetch.fulfillRequest",
                Some(&session_id),
                json!({"requestId": request_id, "responseCode": 200}),
            )
            .await;
            assert_eq!(
                omitted_body.last().unwrap()["error"]["message"],
                "ResponseBodyUnavailable",
                "{omitted_body:?}"
            );
            Some((
                "Fetch.fulfillRequest",
                json!({
                    "requestId": request_id, "responseCode": 200,
                    "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                    "body": BASE64_STANDARD.encode("<!doctype html><main>replacement</main>"),
                }),
            ))
        }
    };
    if let Some((method, params)) = follow_up {
        let response = send_cdp_command(&mut handler, 8, method, Some(&session_id), params).await;
        assert_eq!(
            response.last().unwrap()["result"],
            json!({}),
            "{response:?}"
        );
    }

    let mut replied = false;
    let mut document_loaded = false;
    let mut observed = recv_until_match(&mut driver, |message| {
        replied |= message["id"] == 4;
        document_loaded |=
            message["method"] == "Page.loadEventFired" && message["sessionId"] == target.session_id;
        replied && document_loaded
    })
    .await;
    observed.extend(send_cdp_command(&mut driver, 5, "Browser.getVersion", None, json!({})).await);
    let replies: Vec<_> = observed
        .iter()
        .filter(|message| message["id"] == 4)
        .collect();
    let failed: Vec<_> = observed
        .iter()
        .filter(|message| {
            message["method"] == "Network.loadingFailed"
                && message["params"]["requestId"] == *network_id
        })
        .collect();
    assert_eq!(replies.len(), 1, "{decision:?} {observed:?}");
    if decision == TruncatedBodyDecision::Fulfill {
        assert!(
            replies[0]["result"].get("errorText").is_none(),
            "{observed:?}"
        );
        assert!(failed.is_empty(), "{observed:?}");
        assert_eq!(
            observed
                .iter()
                .filter(|message| message["method"] == "Network.loadingFinished"
                    && message["params"]["requestId"] == *network_id)
                .count(),
            1,
            "{observed:?}"
        );
        assert_eq!(
            cdp_runtime_evaluate_string(
                &mut driver,
                &target.session_id,
                6,
                "document.querySelector('main').textContent"
            )
            .await,
            "replacement"
        );
    } else {
        assert_eq!(
            replies[0]["result"]["errorText"], "net::ERR_FAILED",
            "{decision:?} {observed:?}"
        );
        assert_eq!(failed.len(), 1, "{decision:?} {observed:?}");
        assert_eq!(
            failed[0]["params"]["errorText"],
            replies[0]["result"]["errorText"]
        );
        assert!(
            observed
                .iter()
                .any(|message| message["method"] == "Page.frameNavigated"
                    && message["params"]["frame"]["unreachableUrl"] == url),
            "{observed:?}"
        );
        assert!(
            !observed
                .iter()
                .any(|message| message["method"] == "Network.responseReceived"
                    && message["params"]["requestId"] == *network_id),
            "{observed:?}"
        );
    }
    let _ = handler.close(None).await;
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_document_response_handlers_share_one_navigation() {
    for decision in [
        DocumentResponseDecision::Modify,
        DocumentResponseDecision::FulfillHeadersOnly,
        DocumentResponseDecision::FulfillEmptyBody,
        DocumentResponseDecision::Replace,
        DocumentResponseDecision::FulfillRequest,
        DocumentResponseDecision::DisableWhileReading,
        DocumentResponseDecision::ReplaceNextRegistration,
    ] {
        verify_document_response_chain(decision).await;
    }
}

async fn verify_document_response_chain(decision: DocumentResponseDecision) {
    let tail = Arc::new(tokio::sync::Notify::new());
    let (fixture_addr, fixture_server) =
        spawn_response_stage_streaming_document_fixture_server(tail.clone()).await;
    let url = format!("http://{fixture_addr}/page");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let enabled = send_cdp_command(
        &mut driver,
        3,
        "Network.enable",
        Some(&target.session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));

    let first_stage = if decision == DocumentResponseDecision::FulfillRequest {
        "Request"
    } else {
        "Response"
    };
    let (mut first, first_session) = attach_fetch_handler(
        &endpoint,
        &target.target_id,
        json!({"patterns": [{"urlPattern": "*page", "requestStage": first_stage}]}),
    )
    .await;
    let response_filter =
        json!({"patterns": [{"urlPattern": "*page", "requestStage": "Response"}]});
    let (mut second, second_session) =
        attach_fetch_handler(&endpoint, &target.target_id, response_filter.clone()).await;
    send_cdp_command_without_wait(
        &mut driver,
        4,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": url}),
    )
    .await;
    let first_pause = recv_until_match(&mut first, |message| {
        message["method"] == "Fetch.requestPaused"
            && message["sessionId"] == first_session
            && message["params"]["request"]["url"] == url
    })
    .await;
    let first_pause = &first_pause.last().unwrap()["params"];
    let request_id = &first_pause["requestId"];
    let network_id = &first_pause["networkId"];
    assert!(
        request_id.is_string() && network_id.is_string(),
        "{first_pause:?}"
    );

    let (method, params, status, expected_text) = match decision {
        DocumentResponseDecision::Modify => (
            "Fetch.continueResponse",
            json!({
                "requestId": request_id, "responseCode": 201, "responsePhrase": "Created",
                "responseHeaders": [{"name": "Content-Type", "value": "text/html"}, {"name": "X-Chain", "value": "first"}],
            }),
            201,
            "head tail",
        ),
        DocumentResponseDecision::FulfillHeadersOnly => (
            "Fetch.fulfillRequest",
            json!({"requestId": request_id, "responseCode": 201, "responseHeaders": [{"name": "Content-Type", "value": "text/html"}]}),
            201,
            "head tail",
        ),
        DocumentResponseDecision::FulfillEmptyBody => (
            "Fetch.fulfillRequest",
            json!({"requestId": request_id, "responseCode": 202, "responseHeaders": [{"name": "Content-Type", "value": "text/html"}], "body": ""}),
            202,
            "",
        ),
        DocumentResponseDecision::Replace | DocumentResponseDecision::FulfillRequest => (
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id, "responseCode": 202,
                "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                "body": BASE64_STANDARD.encode("<!doctype html><main>replacement</main>"),
            }),
            202,
            "replacement",
        ),
        DocumentResponseDecision::DisableWhileReading => {
            send_cdp_command_without_wait(
                &mut first,
                3,
                "Fetch.getResponseBody",
                Some(&first_session),
                json!({"requestId": request_id}),
            )
            .await;
            ("Fetch.disable", json!({}), 200, "head tail")
        }
        DocumentResponseDecision::ReplaceNextRegistration => {
            for (id, method, params) in [
                (3, "Fetch.disable", json!({})),
                (4, "Fetch.enable", response_filter),
            ] {
                let reply =
                    send_cdp_command(&mut second, id, method, Some(&second_session), params).await;
                assert_eq!(reply.last().unwrap()["result"], json!({}), "{reply:?}");
            }
            (
                "Fetch.continueResponse",
                json!({"requestId": request_id}),
                200,
                "head tail",
            )
        }
    };
    let ack = send_cdp_command(&mut first, 4, method, Some(&first_session), params).await;
    assert_eq!(
        ack.last().unwrap()["result"],
        json!({}),
        "{decision:?} {ack:?}"
    );
    assert!(ack.iter().all(|message| message["id"] != 3), "{ack:?}");
    if decision == DocumentResponseDecision::DisableWhileReading {
        tail.notify_one();
    }

    if decision != DocumentResponseDecision::ReplaceNextRegistration {
        let next = recv_until_match(&mut second, |message| {
            message["method"] == "Fetch.requestPaused"
                && message["sessionId"] == second_session
                && message["params"]["request"]["url"] == url
        })
        .await;
        let pause = &next.last().unwrap()["params"];
        assert_eq!(pause["responseStatusCode"], status, "{decision:?} {next:?}");
        assert_eq!(pause["networkId"], *network_id);
        assert_ne!(pause["requestId"], *request_id, "{decision:?} {next:?}");
        if decision == DocumentResponseDecision::Modify {
            assert!(
                pause["responseHeaders"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|header| { header["name"] == "X-Chain" && header["value"] == "first" }),
                "{pause:?}"
            );
        }
        if decision != DocumentResponseDecision::DisableWhileReading {
            tail.notify_one();
        }
        let read = send_cdp_command(
            &mut second,
            5,
            "Fetch.getResponseBody",
            Some(&second_session),
            json!({"requestId": pause["requestId"]}),
        )
        .await;
        let bytes = BASE64_STANDARD
            .decode(read.last().unwrap()["result"]["body"].as_str().unwrap())
            .unwrap();
        if decision == DocumentResponseDecision::FulfillEmptyBody {
            assert!(bytes.is_empty(), "{bytes:?}");
        } else {
            assert!(String::from_utf8_lossy(&bytes).contains(expected_text));
        }
        let continued = send_cdp_command(
            &mut second,
            6,
            "Fetch.continueResponse",
            Some(&second_session),
            json!({"requestId": pause["requestId"]}),
        )
        .await;
        assert_eq!(
            continued.last().unwrap()["result"],
            json!({}),
            "{continued:?}"
        );
    } else {
        tail.notify_one();
    }

    let mut replied = false;
    let mut finished = false;
    let mut messages = recv_until_match(&mut driver, |message| {
        replied |= message["id"] == 4;
        finished |= matches!(
            message["method"].as_str(),
            Some("Network.loadingFinished" | "Network.loadingFailed")
        ) && message["params"]["requestId"] == *network_id;
        replied && finished
    })
    .await;
    messages.extend(send_cdp_command(
        &mut driver,
        5,
        "Runtime.evaluate",
        Some(&target.session_id),
        json!({"expression": "document.querySelector('main')?.textContent ?? ''", "returnByValue": true}),
    ).await);
    assert_eq!(
        messages.last().unwrap()["result"]["result"]["value"],
        expected_text
    );
    let replies: Vec<_> = messages
        .iter()
        .filter(|message| message["id"] == 4)
        .collect();
    assert_eq!(replies.len(), 1, "{messages:?}");
    let reply = replies[0];
    assert!(
        reply["result"].is_object() && reply["result"].get("errorText").is_none(),
        "{messages:?}"
    );
    let responses: Vec<_> = messages
        .iter()
        .filter(|message| {
            message["method"] == "Network.responseReceived"
                && message["params"]["requestId"] == *network_id
        })
        .collect();
    assert_eq!(responses.len(), 1, "{messages:?}");
    assert_eq!(responses[0]["params"]["response"]["status"], status);
    let terminals: Vec<_> = messages
        .iter()
        .filter(|message| {
            matches!(
                message["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && message["params"]["requestId"] == *network_id
        })
        .collect();
    assert_eq!(terminals.len(), 1, "{messages:?}");
    assert_eq!(terminals[0]["method"], "Network.loadingFinished");

    let _ = first.close(None).await;
    let _ = second.close(None).await;
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}
