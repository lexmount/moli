use std::sync::atomic::{AtomicUsize, Ordering};

use super::document_response_chain::{expect_command_success, pause_for};
use super::fetch_pause_removal::attach_fetch_handler;
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestDecision {
    FirstOnly,
    BothWithConfiguredHandlers,
    DisableLastWhilePaused,
    DisableLastAfterContinue,
    DisableFirstAtResponse,
    ReenableFirst,
    Authenticate,
    DisableAuthHandler,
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
                        "fetch('/probe').then(r => r.text()).then(body => postMessage(body));",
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
    let first_patterns = if both {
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
    expect_command_success(
        &mut first,
        3,
        &first_session,
        "Fetch.continueRequest",
        json!({
            "requestId": first_id, "interceptResponse": true,
        }),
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
    } else {
        expect_command_success(
            &mut second,
            3,
            &second_session,
            "Fetch.continueRequest",
            json!({
                "requestId": second_id, "interceptResponse": both || disable_first_at_response,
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
    if decision != RequestDecision::ReenableFirst {
        let response_status = if decision == RequestDecision::DisableAuthHandler {
            401
        } else {
            200
        };
        let first_response =
            pause_for(&mut first, &first_session, &url, Some(response_status)).await;
        assert_eq!(first_response["requestId"], *first_id);
        assert_eq!(first_response["networkId"], *network_id);
        let params = if both {
            json!({"requestId": first_id, "responseCode": 201, "responseHeaders": [{"name": "x-handler", "value": "first"}]})
        } else {
            json!({"requestId": first_id})
        };
        if disable_first_at_response {
            expect_command_success(&mut first, 6, &first_session, "Fetch.disable", json!({})).await;
        } else {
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
    if both || disable_first_at_response {
        let status = if both { 201 } else { 200 };
        let second_response = pause_for(&mut second, &second_session, &url, Some(status)).await;
        assert_eq!(second_response["requestId"], *second_id);
        assert_eq!(second_response["networkId"], *network_id);
        expect_command_success(
            &mut second,
            5,
            &second_session,
            "Fetch.continueResponse",
            json!({"requestId": second_id}),
        )
        .await;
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
    let expected_body = if decision == RequestDecision::DisableAuthHandler {
        "auth required"
    } else {
        "response override body"
    };
    assert!(value.contains(expected_body), "{decision:?} {messages:?}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        if decision == RequestDecision::Authenticate {
            2
        } else {
            1
        }
    );
    abort_test_cdp_server(protocol_server).await;
}
