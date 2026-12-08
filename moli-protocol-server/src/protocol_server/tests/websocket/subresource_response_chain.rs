use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::document_response_chain::{expect_command_success, pause_for};
use super::fetch_pause_removal::attach_fetch_handler;
use super::*;

const FETCH_WITH_LOAD_METADATA: &str = "fetch('/probe', {priority: 'low', referrerPolicy: 'no-referrer'}).then(async response => JSON.stringify([response.status, response.headers.get('x-handler'), await response.text()]))";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestDecision {
    FirstOnly,
    BothWithConfiguredHandlers,
    ConfiguredResponse,
    SuppressConfiguredResponse,
    DisableLastAtResponse,
    DetachLastAtResponse,
    FulfillAtRequest,
    FulfillAtResponse,
    FulfillHeadersOnly,
    FulfillEmptyBody,
    DisableLastWhilePaused,
    DisableLastAfterContinue,
    DisableFirstAtResponse,
    ReenableFirst,
    Authenticate,
    DisableAuthHandler,
}

#[tokio::test]
async fn websocket_cdp_response_only_pause_survives_first_handler_disable() {
    verify_handler_disable_before_response_headers(false).await;
}

#[tokio::test]
async fn websocket_cdp_late_auth_reaches_response_handler_after_auth_handler_disable() {
    verify_handler_disable_before_response_headers(true).await;
}

async fn verify_handler_disable_before_response_headers(auth_required: bool) {
    let requested = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let hits = Arc::new(AtomicUsize::new(0));
    let probe = {
        let (requested, release, hits) = (requested.clone(), release.clone(), hits.clone());
        move || {
            let (requested, release, hits) = (requested.clone(), release.clone(), hits.clone());
            async move {
                if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    requested.notify_one();
                    release.notified().await;
                }
                if auth_required {
                    (
                        axum::http::StatusCode::UNAUTHORIZED,
                        [("WWW-Authenticate", "Basic realm=\"late-auth\"")],
                        "probe body",
                    )
                        .into_response()
                } else {
                    "probe body".into_response()
                }
            }
        }
    };
    let (fixture_addr, _fixture_server) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/page",
                get(|| async { axum::response::Html("<main>container</main>") }),
            )
            .route("/probe", get(probe)),
        "fetch-disable-before-response-headers",
    );
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let navigation = send_cdp_command(
        &mut driver,
        3,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": format!("http://{fixture_addr}/page")}),
    )
    .await;
    assert!(
        navigation.last().unwrap()["result"]["loaderId"].is_string(),
        "{navigation:?}"
    );
    let response_filter =
        json!({"patterns": [{"urlPattern": "*/probe", "requestStage": "Response"}]});
    let first_filter = if auth_required {
        json!({"handleAuthRequests": true, "patterns": [{"urlPattern": "*/probe", "requestStage": "Request"}]})
    } else {
        response_filter.clone()
    };
    let (mut first, first_session) =
        attach_fetch_handler(&endpoint, &target.target_id, first_filter).await;
    let (mut second, second_session) =
        attach_fetch_handler(&endpoint, &target.target_id, response_filter).await;
    let url = format!("http://{fixture_addr}/probe");
    send_cdp_command_without_wait(
        &mut driver, 4, "Runtime.evaluate", Some(&target.session_id),
        json!({"expression": "fetch('/probe').then(async r => [r.status, await r.text()])", "awaitPromise": true, "returnByValue": true}),
    ).await;
    let request = if auth_required {
        let pause = pause_for(&mut first, &first_session, &url, None).await;
        expect_command_success(
            &mut first,
            3,
            &first_session,
            "Fetch.continueRequest",
            json!({
                "requestId": pause["requestId"], "interceptResponse": true,
            }),
        )
        .await;
        Some(pause)
    } else {
        None
    };
    tokio::time::timeout(Duration::from_secs(5), requested.notified())
        .await
        .unwrap();
    expect_command_success(&mut first, 4, &first_session, "Fetch.disable", json!({})).await;
    release.notify_one();

    let is_probe_pause = |event: &Value| {
        matches!(
            event["method"].as_str(),
            Some("Fetch.authRequired" | "Fetch.requestPaused")
        ) && event["params"]["request"]["url"] == url
    };
    let messages = tokio::select! {
        events = recv_until_match(&mut second, is_probe_pause) => events,
        events = recv_until_match(&mut first, is_probe_pause) => panic!("disabled handler received a pause: {events:?}"),
        events = recv_until_match(&mut driver, |event| event["id"] == 4 || is_probe_pause(event)) => {
            panic!("the remaining handler must receive the response before the request settles: {events:?}");
        }
    };
    let event = messages.last().unwrap();
    let status = if auth_required { 401 } else { 200 };
    assert_eq!(event["method"], "Fetch.requestPaused", "{messages:?}");
    assert_eq!(event["sessionId"], second_session);
    assert_eq!(event["params"]["responseStatusCode"], status, "{event:?}");
    if let Some(request) = request {
        assert_eq!(event["params"]["networkId"], request["networkId"]);
    }
    expect_command_success(
        &mut second,
        3,
        &second_session,
        "Fetch.continueResponse",
        json!({
            "requestId": event["params"]["requestId"],
        }),
    )
    .await;
    let result = recv_until_id(&mut driver, 4).await;
    assert_eq!(
        result.last().unwrap()["result"]["result"]["value"],
        json!([status, "probe body"]),
        "{result:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    abort_test_cdp_server(protocol_server).await;
}

#[tokio::test]
async fn websocket_cdp_subresource_response_stage_honors_each_request_override() {
    let fetch = "fetch('/probe').then(response => response.text())";
    for expression in [
        fetch,
        r#"new Promise(resolve => {
            const frame = document.createElement('iframe');
            frame.onload = () => resolve(frame.contentDocument.querySelector('main').textContent);
            frame.src = '/probe';
            document.body.append(frame);
        })"#,
        r#"new Promise(resolve => {
            const worker = new Worker('/worker.js');
            worker.onmessage = event => resolve(event.data);
        })"#,
    ] {
        verify_response_stage_overrides(expression, RequestDecision::FirstOnly).await;
    }
    for decision in [
        RequestDecision::BothWithConfiguredHandlers,
        RequestDecision::DisableLastWhilePaused,
        RequestDecision::DisableLastAfterContinue,
        RequestDecision::DisableFirstAtResponse,
        RequestDecision::ReenableFirst,
        RequestDecision::Authenticate,
        RequestDecision::DisableAuthHandler,
    ] {
        verify_response_stage_overrides(fetch, decision).await;
    }
}

#[tokio::test]
async fn websocket_cdp_subresource_response_chain_retains_edits_and_replacements() {
    let expressions = [
        FETCH_WITH_LOAD_METADATA,
        "new Promise(resolve => { const worker = new Worker('/worker.js'); worker.onmessage = event => resolve(event.data); })",
    ];
    for (expression, release) in expressions.into_iter().zip([
        RequestDecision::DisableLastAtResponse,
        RequestDecision::DetachLastAtResponse,
    ]) {
        for decision in [
            RequestDecision::ConfiguredResponse,
            RequestDecision::SuppressConfiguredResponse,
            release,
            RequestDecision::FulfillAtRequest,
            RequestDecision::FulfillAtResponse,
            RequestDecision::FulfillHeadersOnly,
            RequestDecision::FulfillEmptyBody,
        ] {
            verify_response_stage_overrides(expression, decision).await;
        }
    }
    let iframe = r#"new Promise(resolve => {
        const frame = document.createElement('iframe');
        frame.onload = () => resolve(frame.contentDocument.querySelector('main').textContent);
        frame.src = '/probe';
        document.body.append(frame);
    })"#;
    for decision in [
        RequestDecision::FulfillAtRequest,
        RequestDecision::FulfillAtResponse,
        RequestDecision::FulfillHeadersOnly,
    ] {
        verify_response_stage_overrides(iframe, decision).await;
    }
}

async fn verify_response_stage_overrides(expression: &str, decision: RequestDecision) {
    let hits = Arc::new(AtomicUsize::new(0));
    let requested = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let auth_required = matches!(
        decision,
        RequestDecision::Authenticate | RequestDecision::DisableAuthHandler
    );
    let gate_first_response =
        auth_required || decision == RequestDecision::DisableLastAfterContinue;
    let handler = {
        let hits = hits.clone();
        let requested = requested.clone();
        let release = release.clone();
        move |headers: axum::http::HeaderMap| {
            let requested = requested.clone();
            let release = release.clone();
            let attempt = hits.fetch_add(1, Ordering::SeqCst);
            async move {
                if gate_first_response && attempt == 0 {
                    requested.notify_one();
                    release.notified().await;
                }
                if auth_required
                    && headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        != Some("Basic dXNlcjpwYXNz")
                {
                    return (
                        axum::http::StatusCode::UNAUTHORIZED,
                        [("WWW-Authenticate", "Basic realm=\"response-override\"")],
                        "auth required",
                    )
                        .into_response();
                }
                axum::response::Html("<main>response override body</main>").into_response()
            }
        }
    };
    let (fixture_addr, _fixture_server) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/page",
                get(|| async { axum::response::Html("<!doctype html><body>container</body>") }),
            )
            .route("/probe", get(handler))
            .route(
                "/worker.js",
                get(|| async {
                    (
                        [("Content-Type", "text/javascript")],
                        "fetch('/probe').then(async r => postMessage(JSON.stringify([r.status, r.headers.get('x-handler'), await r.text()])));",
                    )
                }),
            ),
        "subresource-response-overrides",
    );
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let page_url = format!("http://{fixture_addr}/page");
    let url = format!("http://{fixture_addr}/probe");
    let navigation = send_cdp_command(
        &mut driver,
        3,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": page_url}),
    )
    .await;
    assert!(
        navigation.last().unwrap()["result"]["loaderId"].is_string(),
        "{navigation:?}"
    );
    assert!(
        navigation.last().unwrap()["result"]["errorText"].is_null(),
        "{navigation:?}"
    );

    let request_pattern = json!({"urlPattern": "*/probe", "requestStage": "Request"});
    let response_pattern = json!({"urlPattern": "*/probe", "requestStage": "Response"});
    let both = decision == RequestDecision::BothWithConfiguredHandlers;
    let disable_first_at_response = decision == RequestDecision::DisableFirstAtResponse;
    let release_last_at_response = matches!(
        decision,
        RequestDecision::DisableLastAtResponse | RequestDecision::DetachLastAtResponse
    );
    let suppress_configured_response = decision == RequestDecision::SuppressConfiguredResponse;
    let configured_response =
        suppress_configured_response || decision == RequestDecision::ConfiguredResponse;
    let fulfill_at_request = decision == RequestDecision::FulfillAtRequest;
    let replacement = "<main>response replacement</main>";
    let original = "<main>response override body</main>";
    let fulfill_at_response = match decision {
        RequestDecision::FulfillAtResponse => Some(Some(replacement)),
        RequestDecision::FulfillHeadersOnly => Some(None),
        RequestDecision::FulfillEmptyBody => Some(Some("")),
        _ => None,
    };
    let replacement_headers = json!([
        {"name": "Content-Type", "value": "text/html"},
        {"name": "X-Handler", "value": "replacement"}
    ]);
    let replace = |id: &Value, body: Option<&str>| {
        let mut params = json!({
            "requestId": id, "responseCode": 202, "responseHeaders": replacement_headers,
        });
        if let Some(body) = body {
            params["body"] = json!(base64::engine::general_purpose::STANDARD.encode(body));
        }
        params
    };
    let first_patterns = if both || configured_response {
        json!([request_pattern, response_pattern])
    } else {
        json!([request_pattern])
    };
    let (mut first, first_session) = attach_fetch_handler(
        &endpoint,
        &target.target_id,
        json!({"patterns": first_patterns}),
    )
    .await;
    let (mut second, second_session) = attach_fetch_handler(
        &endpoint,
        &target.target_id,
        json!({"patterns": [request_pattern], "handleAuthRequests": auth_required}),
    )
    .await;
    let mut configured = if both {
        Some(
            attach_fetch_handler(
                &endpoint,
                &target.target_id,
                json!({"patterns": [response_pattern]}),
            )
            .await,
        )
    } else {
        None
    };
    send_cdp_command_without_wait(
        &mut driver,
        4,
        "Runtime.evaluate",
        Some(&target.session_id),
        json!({
            "expression": expression, "awaitPromise": true, "returnByValue": true,
        }),
    )
    .await;
    let first_request = pause_for(&mut first, &first_session, &url, None).await;
    let first_id = &first_request["requestId"];
    let network_id = &first_request["networkId"];
    assert!(network_id.is_string(), "{first_request:?}");
    let mut params = json!({"requestId": first_id});
    if suppress_configured_response || !configured_response {
        params["interceptResponse"] = json!(!suppress_configured_response);
    }
    expect_command_success(
        &mut first,
        3,
        &first_session,
        "Fetch.continueRequest",
        params,
    )
    .await;
    let second_request = pause_for(&mut second, &second_session, &url, None).await;
    let second_id = &second_request["requestId"];
    assert_eq!(second_request["networkId"], *network_id);
    assert_ne!(first_id, second_id);

    if decision == RequestDecision::ReenableFirst {
        expect_command_success(&mut first, 4, &first_session, "Fetch.disable", json!({})).await;
        expect_command_success(
            &mut first,
            5,
            &first_session,
            "Fetch.enable",
            json!({"patterns": first_patterns}),
        )
        .await;
    }
    if decision == RequestDecision::DisableLastWhilePaused {
        expect_command_success(&mut second, 3, &second_session, "Fetch.disable", json!({})).await;
    } else if fulfill_at_request {
        expect_command_success(
            &mut second,
            3,
            &second_session,
            "Fetch.fulfillRequest",
            replace(second_id, Some(replacement)),
        )
        .await;
    } else {
        expect_command_success(
            &mut second,
            3,
            &second_session,
            "Fetch.continueRequest",
            json!({
                "requestId": second_id, "interceptResponse": both || disable_first_at_response || release_last_at_response || suppress_configured_response || fulfill_at_response.is_some(),
            }),
        )
        .await;
    }
    if gate_first_response {
        tokio::time::timeout(Duration::from_secs(5), requested.notified())
            .await
            .unwrap();
        if decision == RequestDecision::DisableLastAfterContinue {
            expect_command_success(&mut second, 4, &second_session, "Fetch.disable", json!({}))
                .await;
        }
        release.notify_one();
    }
    if auth_required {
        let messages = recv_until_match(&mut second, |event| {
            event["method"] == "Fetch.authRequired"
                && event["sessionId"] == second_session
                && event["params"]["requestId"] == *second_id
        })
        .await;
        assert_eq!(
            messages.last().unwrap()["params"]["authChallenge"]["scheme"],
            "basic"
        );
        if decision == RequestDecision::DisableAuthHandler {
            expect_command_success(&mut second, 4, &second_session, "Fetch.disable", json!({}))
                .await;
        } else {
            expect_command_success(&mut second, 4, &second_session, "Fetch.continueWithAuth", json!({
                "requestId": second_id,
                "authChallengeResponse": {"response": "ProvideCredentials", "username": "user", "password": "pass"},
            })).await;
        }
    }
    if decision != RequestDecision::ReenableFirst && !suppress_configured_response {
        let response_status = if fulfill_at_request {
            202
        } else if decision == RequestDecision::DisableAuthHandler {
            401
        } else {
            200
        };
        let first_response =
            pause_for(&mut first, &first_session, &url, Some(response_status)).await;
        assert_eq!(first_response["requestId"], *first_id);
        assert_eq!(first_response["networkId"], *network_id);
        if fulfill_at_request && expression == FETCH_WITH_LOAD_METADATA {
            for event in [&second_request, &first_response] {
                assert_eq!(event["request"]["initialPriority"], "Low");
                assert_eq!(event["request"]["referrerPolicy"], "no-referrer");
            }
        }
        let params = if both || release_last_at_response {
            json!({"requestId": first_id, "responseCode": 201, "responseHeaders": [{"name": "x-handler", "value": "first"}]})
        } else {
            json!({"requestId": first_id})
        };
        if disable_first_at_response {
            expect_command_success(&mut first, 6, &first_session, "Fetch.disable", json!({})).await;
        } else if let Some(body) = fulfill_at_response {
            expect_command_success(
                &mut first,
                6,
                &first_session,
                "Fetch.fulfillRequest",
                replace(first_id, body),
            )
            .await;
        } else {
            if fulfill_at_request {
                assert_eq!(first_response["responseHeaders"], replacement_headers);
                assert_paused_body(&mut first, 7, &first_session, first_id, replacement).await;
            }
            expect_command_success(
                &mut first,
                6,
                &first_session,
                "Fetch.continueResponse",
                params,
            )
            .await;
        }
    }
    if both
        || disable_first_at_response
        || release_last_at_response
        || suppress_configured_response
        || fulfill_at_response.is_some()
    {
        let status = if fulfill_at_response.is_some() {
            202
        } else if both || release_last_at_response {
            201
        } else {
            200
        };
        let second_response = pause_for(&mut second, &second_session, &url, Some(status)).await;
        assert_eq!(second_response["requestId"], *second_id);
        assert_eq!(second_response["networkId"], *network_id);
        if let Some(body) = fulfill_at_response {
            assert_eq!(second_response["responseHeaders"], replacement_headers);
            assert_paused_body(
                &mut second,
                6,
                &second_session,
                second_id,
                body.unwrap_or(original),
            )
            .await;
        }
        if decision == RequestDecision::DetachLastAtResponse {
            let replies = send_cdp_command(
                &mut second,
                5,
                "Target.detachFromTarget",
                None,
                json!({"sessionId": second_session}),
            )
            .await;
            assert_eq!(replies.last().unwrap()["result"], json!({}), "{replies:?}");
        } else if release_last_at_response {
            expect_command_success(&mut second, 5, &second_session, "Fetch.disable", json!({}))
                .await;
        } else {
            expect_command_success(
                &mut second,
                5,
                &second_session,
                "Fetch.continueResponse",
                json!({"requestId": second_id}),
            )
            .await;
        }
    }
    if let Some((third, third_session)) = configured.as_mut() {
        let response = pause_for(third, third_session, &url, Some(201)).await;
        assert_eq!(response["networkId"], *network_id);
        assert_eq!(
            response["responseHeaders"],
            json!([{"name": "x-handler", "value": "first"}])
        );
        expect_command_success(
            third,
            3,
            third_session,
            "Fetch.continueResponse",
            json!({"requestId": response["requestId"]}),
        )
        .await;
    }
    let messages = recv_until_match(&mut driver, |event| event["id"] == 4).await;
    let value = messages.last().unwrap()["result"]["result"]["value"]
        .as_str()
        .unwrap_or_default();
    let fulfilled_body = if fulfill_at_request {
        Some(replacement)
    } else {
        fulfill_at_response.map(|body| body.unwrap_or(original))
    };
    let expected_body = if let Some(body) = fulfilled_body {
        body.trim_start_matches("<main>")
            .trim_end_matches("</main>")
    } else if decision == RequestDecision::DisableAuthHandler {
        "auth required"
    } else {
        "response override body"
    };
    assert!(value.contains(expected_body), "{decision:?} {messages:?}");
    if release_last_at_response {
        let response: Value = serde_json::from_str(value).unwrap();
        assert_eq!(response[0], 201);
        assert_eq!(response[1], "first");
    }
    if let Some(body) = fulfilled_body
        && !expression.contains("iframe")
    {
        assert_eq!(
            serde_json::from_str::<Value>(value).unwrap(),
            json!([202, "replacement", body])
        );
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        if decision == RequestDecision::Authenticate {
            2
        } else if fulfill_at_request {
            0
        } else {
            1
        }
    );
    abort_test_cdp_server(protocol_server).await;
}

async fn assert_paused_body(
    socket: &mut super::fetch_pause_removal::CdpSocket,
    command_id: u64,
    session: &str,
    request_id: &Value,
    expected: &str,
) {
    let replies = send_cdp_command(
        socket,
        command_id,
        "Fetch.getResponseBody",
        Some(session),
        json!({"requestId": request_id}),
    )
    .await;
    let result = &replies.last().unwrap()["result"];
    let body = result["body"]
        .as_str()
        .unwrap_or_else(|| panic!("{replies:?}"));
    if result["base64Encoded"] == true {
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(body)
                .unwrap(),
            expected.as_bytes()
        );
    } else {
        assert_eq!(body, expected);
    }
}
