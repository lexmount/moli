use super::*;
use axum::body::Bytes;
use base64::{Engine as _, engine::general_purpose::STANDARD};

mod http_errors;
mod resource_loading;
mod stylesheets;

async fn intercepted_parser_script_has_one_network_terminal(
    action: &str,
    failed: bool,
    count: usize,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route(
                    "/page",
                    get(move || async move {
                        (
                            [("content-type", "text/html")],
                            format!(
                                "<!doctype html>{}<p>loaded</p>",
                                "<script src='/script.js'></script>".repeat(count)
                            ),
                        )
                    }),
                )
                .route(
                    "/script.js",
                    get(|| async {
                        (
                            [("content-type", "text/javascript")],
                            "globalThis.scriptLoaded = true;",
                        )
                    }),
                ),
        )
        .await
        .unwrap();
    });

    let mut ctx = TestContext::new();
    ctx.with_fixture(|conn| {
        conn.install_browser_context_fixture_for_test(attached_browser_context());
    });
    ctx.process_async(json!({
        "id": 1, "sessionId": "SID-1", "method": "Network.enable",
    }))
    .await;
    ctx.expect_result(1, json!({}), Some("SID-1"));
    ctx.process_async(json!({
        "id": 2, "sessionId": "SID-1", "method": "Fetch.enable",
        "params": {"patterns": [{"resourceType": "Script", "urlPattern": "*"}]},
    }))
    .await;
    ctx.expect_result(2, json!({}), Some("SID-1"));
    ctx.process_async(json!({
        "id": 3, "sessionId": "SID-1", "method": "Page.navigate",
        "params": {"url": format!("http://{addr}/page")},
    }))
    .await;

    let script_url = format!("http://{addr}/script.js");
    let mut request_ids = Vec::new();
    for _ in 0..count {
        wait_until_scheduler_message(&mut ctx, "parser script Fetch pause", |message| {
            message["method"] == "Fetch.requestPaused"
                && message["params"]["request"]["url"] == script_url
                && !request_ids.contains(&message["params"]["networkId"])
        })
        .await;
        let paused = ctx
            .sent
            .iter()
            .find(|message| {
                message["method"] == "Fetch.requestPaused"
                    && message["params"]["request"]["url"] == script_url
                    && !request_ids.contains(&message["params"]["networkId"])
            })
            .unwrap()
            .clone();
        network_request_announced_before_fetch_pause(&ctx, &paused, Some("Script"));
        request_ids.push(paused["params"]["networkId"].clone());
        let network_id = paused["params"]["networkId"].as_str().unwrap().to_owned();
        let mut params = json!({"requestId": paused["params"]["requestId"]});
        match action {
            "Fetch.fulfillRequest" => {
                params["responseCode"] = json!(200);
                params["responseHeaders"] =
                    json!([{"name": "Content-Type", "value": "text/javascript"}]);
                params["body"] = json!(STANDARD.encode(b"globalThis.scriptLoaded = true;"));
            }
            "Fetch.failRequest" => params["errorReason"] = json!("BlockedByClient"),
            "Fetch.disable" => params = json!({}),
            "Fetch.continueRequest" if failed => {
                // Stop the listener before resuming so transport failure is deterministic.
                server.abort();
                let _ = (&mut server).await;
            }
            "Fetch.continueRequest" => {}
            _ => panic!("unsupported test action"),
        }
        ctx.process_async(json!({
            "id": 4, "sessionId": "SID-1", "method": action, "params": params,
        }))
        .await;
        ctx.expect_result(4, json!({}), Some("SID-1"));

        // Only drive real completion inputs: an extra Runtime.evaluate could mask
        // missing autonomous delivery, and a different request's terminal cannot
        // remove this request from Playwright's inflight set.
        let terminal = if failed {
            "Network.loadingFailed"
        } else {
            "Network.loadingFinished"
        };
        wait_until_scheduler_message(&mut ctx, terminal, |message| {
            message["method"] == terminal && message["params"]["requestId"] == network_id
        })
        .await;
    }
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let requests = ctx
        .sent
        .iter()
        .filter(|message| {
            message["method"] == "Network.requestWillBeSent"
                && message["params"]["request"]["url"] == script_url
        })
        .collect::<Vec<_>>();
    assert_eq!(
        requests.len(),
        count,
        "completion must reuse the paused request: {requests:?}"
    );
    for network_id in request_ids {
        let terminals = ctx
            .sent
            .iter()
            .filter(|message| {
                matches!(
                    message["method"].as_str(),
                    Some("Network.loadingFinished" | "Network.loadingFailed")
                ) && message["params"]["requestId"] == network_id
            })
            .collect::<Vec<_>>();
        assert_eq!(
            terminals.len(),
            1,
            "one terminal per paused request: {terminals:?}"
        );
        if action == "Fetch.failRequest" {
            assert_eq!(
                terminals[0]["params"]["errorText"],
                "net::ERR_BLOCKED_BY_CLIENT"
            );
        }
        if !failed {
            let responses = ctx
                .sent
                .iter()
                .filter(|message| {
                    message["method"] == "Network.responseReceived"
                        && message["params"]["requestId"] == network_id
                })
                .collect::<Vec<_>>();
            assert_eq!(
                responses.len(),
                1,
                "one response per paused request: {responses:?}"
            );
            let response_index = ctx
                .sent
                .iter()
                .position(|message| *message == *responses[0])
                .unwrap();
            let terminal_index = ctx
                .sent
                .iter()
                .position(|message| *message == *terminals[0])
                .unwrap();
            assert!(
                response_index < terminal_index,
                "response must precede its terminal"
            );
        }
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_parser_script_finishes_the_paused_network_request() {
    intercepted_parser_script_has_one_network_terminal("Fetch.fulfillRequest", false, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continued_parser_script_finishes_the_paused_network_request() {
    intercepted_parser_script_has_one_network_terminal("Fetch.continueRequest", false, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_parser_script_finishes_the_paused_network_request() {
    intercepted_parser_script_has_one_network_terminal("Fetch.failRequest", true, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continued_parser_script_transport_failure_finishes_the_paused_network_request() {
    intercepted_parser_script_has_one_network_terminal("Fetch.continueRequest", true, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_fetch_finishes_the_paused_parser_script_network_request() {
    intercepted_parser_script_has_one_network_terminal("Fetch.disable", false, 1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn same_url_parser_scripts_finish_distinct_paused_network_requests() {
    intercepted_parser_script_has_one_network_terminal("Fetch.fulfillRequest", false, 2).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeferredScriptContinue {
    Plain,
    Override,
    OverrideThenDisable,
    OverrideThenFulfill,
}

async fn intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
    pattern: Value,
    continuation: DeferredScriptContinue,
) {
    const UPLOAD: &[u8] = &[0, 0x80, 0xff];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fulfill_rewritten = continuation == DeferredScriptContinue::OverrideThenFulfill;
    let chained = fulfill_rewritten || continuation == DeferredScriptContinue::OverrideThenDisable;
    let continue_url = if fulfill_rewritten {
        format!("http://localhost:{}/scripts/continue.js", addr.port())
    } else {
        format!("http://{addr}/scripts/continue.js")
    };
    let first_script = if fulfill_rewritten {
        format!("<script defer crossorigin='anonymous' src='{continue_url}'></script>")
    } else {
        "<script defer src='/scripts/continue.js'></script>".to_owned()
    };
    let script_hits = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let record_script_hits = script_hits.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route(
                    "/page",
                    get(move || async move {
                        (
                            [
                                ("content-type", "text/html"),
                                ("set-cookie", "source=parser; Path=/scripts/fulfill.js; HttpOnly"),
                            ],
                            format!(
                                r#"<!doctype html>
                            <script>
                                globalThis.order = [];
                                document.addEventListener('DOMContentLoaded', () => order.push('dom'));
                            </script>
                            {first_script}
                            <script defer src='/scripts/fulfill.js'></script>
                            <script defer src='/scripts/reject.js'></script>
                            <script>order.push('parser')</script>"#,
                            ),
                        )
                    }),
                )
                .route(
                    "/scripts/{script}",
                    any(
                        move |axum::extract::Path(script): axum::extract::Path<String>,
                              method: Method,
                              headers: HeaderMap,
                              body: Bytes| async move {
                            let redirects = script == "overridden.js";
                            record_script_hits.lock().push((
                                script,
                                method,
                                headers.get("x-parser-probe").cloned(),
                                body,
                            ));
                            if redirects {
                                (
                                    StatusCode::TEMPORARY_REDIRECT,
                                    [("location", "/scripts/redirected.js")],
                                )
                                    .into_response()
                            } else {
                                (
                                    [
                                        ("content-type", "text/javascript"),
                                        ("cache-control", "no-store"),
                                    ],
                                    "order.push('origin');",
                                )
                                    .into_response()
                            }
                        },
                    ),
                ),
        )
        .await
        .unwrap();
    });

    let intercepts_document = pattern.get("resourceType").is_none();
    let page_url = format!("http://{addr}/page");
    let mut ctx = TestContext::new();
    ctx.enable_background_navigation_scheduler_for_test();
    ctx.with_fixture(|conn| {
        let mut browser_context = attached_browser_context();
        if chained {
            assert!(browser_context.assign_attached_session_to_target("TID-1", "SID-2".into()));
        }
        conn.install_browser_context_fixture_for_test(browser_context);
    });
    ctx.process_async(json!({"id": 1, "sessionId": "SID-1", "method": "Network.enable"}))
        .await;
    ctx.expect_result(1, json!({}), Some("SID-1"));
    ctx.process_async(json!({
        "id": 2, "sessionId": "SID-1", "method": "Fetch.enable",
        "params": {"patterns": [pattern]},
    }))
    .await;
    ctx.expect_result(2, json!({}), Some("SID-1"));
    if chained {
        ctx.process_async(json!({
            "id": 9, "sessionId": "SID-2", "method": "Fetch.enable",
            "params": {"patterns": [{"resourceType": "Script", "urlPattern": "*/scripts/continue.js"}]},
        }))
        .await;
        ctx.expect_result(9, json!({}), Some("SID-2"));
    }
    ctx.process_async(json!({
        "id": 3, "sessionId": "SID-1", "method": "Page.navigate", "params": {"url": page_url},
    }))
    .await;
    if intercepts_document {
        let paused = wait_for_request_pause(&mut ctx, &page_url).await;
        ctx.process_async(json!({
            "id": 4, "sessionId": "SID-1", "method": "Fetch.continueRequest",
            "params": {"requestId": paused["params"]["requestId"]},
        }))
        .await;
        ctx.expect_result(4, json!({}), Some("SID-1"));
    }

    let mut requests = Vec::new();
    // Resolve the later scripts first. Their decisions must not depend on the
    // first script running, and their results must not change execution order.
    for (id, path, action) in [
        (5, "reject.js", "Fetch.failRequest"),
        (6, "fulfill.js", "Fetch.fulfillRequest"),
        (7, "continue.js", "Fetch.continueRequest"),
    ] {
        let url = if path == "continue.js" {
            continue_url.clone()
        } else {
            format!("http://{addr}/scripts/{path}")
        };
        let paused = wait_for_request_pause(&mut ctx, &url).await;
        assert_eq!(paused["params"]["resourceType"], "Script");
        let request = network_request_announced_before_fetch_pause(&ctx, &paused, Some("Script"));
        assert_eq!(request["params"]["initiator"]["type"], "parser");
        assert!(
            script_hits.lock().is_empty(),
            "origin contacted before approving {url}"
        );
        let mut params = json!({"requestId": paused["params"]["requestId"]});
        match action {
            "Fetch.failRequest" => params["errorReason"] = json!("BlockedByClient"),
            "Fetch.fulfillRequest" => {
                assert_eq!(
                    paused["params"]["request"]["headers"]["Cookie"],
                    "source=parser"
                );
                params["responseCode"] = json!(200);
                params["responseHeaders"] = json!([
                    {"name": "Content-Type", "value": "text/javascript"},
                ]);
                params["body"] = json!(STANDARD.encode("order.push('fulfilled');"));
            }
            "Fetch.continueRequest" if continuation != DeferredScriptContinue::Plain => {
                params["url"] = json!(format!("http://{addr}/scripts/overridden.js"));
                params["method"] = json!("POST");
                params["postData"] = json!(STANDARD.encode(UPLOAD));
                params["headers"] = json!([{"name": "X-Parser-Probe", "value": "current-request"}]);
            }
            _ => {}
        }
        ctx.process_async(
            json!({"id": id, "sessionId": "SID-1", "method": action, "params": params}),
        )
        .await;
        ctx.expect_result(id, json!({}), Some("SID-1"));
        let network_id = paused["params"]["networkId"].clone();
        if action == "Fetch.continueRequest" && chained {
            let rewritten_url = params["url"].as_str().unwrap();
            let second_pause = wait_for_request_pause(&mut ctx, rewritten_url).await;
            assert_eq!(second_pause["sessionId"], "SID-2");
            assert_eq!(second_pause["params"]["networkId"], network_id);
            assert!(script_hits.lock().is_empty());
            let command = if fulfill_rewritten {
                json!({
                    "id": 10, "sessionId": "SID-2", "method": "Fetch.fulfillRequest",
                    "params": {
                        "requestId": second_pause["params"]["requestId"],
                        "responseCode": 200,
                        "responseHeaders": [{"name": "Content-Type", "value": "text/javascript"}],
                        "body": STANDARD.encode("order.push('rewritten');"),
                    },
                })
            } else {
                json!({"id": 10, "sessionId": "SID-2", "method": "Fetch.disable"})
            };
            ctx.process_async(command).await;
            ctx.expect_result(10, json!({}), Some("SID-2"));
        }
        if action == "Fetch.continueRequest"
            && matches!(
                continuation,
                DeferredScriptContinue::Override | DeferredScriptContinue::OverrideThenDisable
            )
        {
            let redirect =
                wait_for_request_pause(&mut ctx, &format!("http://{addr}/scripts/redirected.js"))
                    .await;
            assert_eq!(redirect["params"]["networkId"], network_id);
            assert_ne!(
                redirect["params"]["requestId"],
                paused["params"]["requestId"]
            );
            assert_eq!(redirect["params"]["request"]["method"], "POST");
            assert!(
                redirect["params"]["request"]["headers"]
                    .get("X-Parser-Probe")
                    .is_none()
            );
            ctx.process_async(json!({"id":11,"sessionId":"SID-1","method":"Fetch.continueRequest","params":{"requestId":redirect["params"]["requestId"]}})).await;
            ctx.expect_result(11, json!({}), Some("SID-1"));
        }
        let terminal = if action == "Fetch.failRequest" {
            "Network.loadingFailed"
        } else {
            "Network.loadingFinished"
        };
        wait_until_scheduler_message(&mut ctx, terminal, |message| {
            message["method"] == terminal && message["params"]["requestId"] == network_id
        })
        .await;
        if action == "Fetch.continueRequest" && fulfill_rewritten {
            let response = ctx
                .sent
                .iter()
                .find(|message| {
                    message["method"] == "Network.responseReceived"
                        && message["params"]["requestId"] == network_id
                })
                .expect("one response for the rewritten request");
            assert_eq!(response["params"]["response"]["url"], params["url"]);
        }
        requests.push((url, network_id, terminal));
    }
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;

    if fulfill_rewritten {
        assert!(
            script_hits.lock().is_empty(),
            "fulfill must not contact the server"
        );
    } else if continuation != DeferredScriptContinue::Plain {
        assert_eq!(
            *script_hits.lock(),
            [
                (
                    "overridden.js".to_owned(),
                    Method::POST,
                    Some("current-request".parse().unwrap()),
                    Bytes::from_static(UPLOAD),
                ),
                (
                    "redirected.js".to_owned(),
                    Method::POST,
                    None,
                    Bytes::from_static(UPLOAD),
                ),
            ],
            "the CDP header override applies only to the initial request"
        );
    } else {
        assert_eq!(
            *script_hits.lock(),
            [("continue.js".to_owned(), Method::GET, None, Bytes::new())]
        );
    }
    for (url, network_id, terminal) in requests {
        assert_eq!(
            ctx.sent
                .iter()
                .filter(|message| {
                    message["method"] == "Network.requestWillBeSent"
                        && message["params"]["request"]["url"] == url
                })
                .count(),
            1,
            "one Network request for {url}"
        );
        let terminals = ctx
            .sent
            .iter()
            .filter(|message| {
                matches!(
                    message["method"].as_str(),
                    Some("Network.loadingFinished" | "Network.loadingFailed")
                ) && message["params"]["requestId"] == network_id
            })
            .collect::<Vec<_>>();
        assert_eq!(terminals.len(), 1, "one terminal for {url}");
        if terminal == "Network.loadingFailed" {
            assert_eq!(
                terminals[0]["params"]["errorText"],
                "net::ERR_BLOCKED_BY_CLIENT"
            );
        }
    }
    ctx.process_async(json!({
        "id": 8, "sessionId": "SID-1", "method": "Runtime.evaluate",
        "params": {"expression": "order", "returnByValue": true},
    }))
    .await;
    let continued_script = if fulfill_rewritten {
        "rewritten"
    } else {
        "origin"
    };
    assert_eq!(
        take_response_by_id(&mut ctx, 8)["result"]["result"]["value"],
        json!(["parser", continued_script, "fulfilled", "dom"])
    );
    server.abort();
}

async fn wait_for_request_pause(ctx: &mut TestContext, url: &str) -> Value {
    let is_pause = |message: &Value| {
        message["method"] == "Fetch.requestPaused" && message["params"]["request"]["url"] == url
    };
    wait_until_scheduler_message(ctx, "Fetch pause or completed navigation", |message| {
        is_pause(message) || message["method"] == "Page.frameStoppedLoading"
    })
    .await;
    ctx.sent
        .iter()
        .find(|message| is_pause(message))
        .cloned()
        .unwrap_or_else(|| panic!("navigation completed without a Fetch pause for {url}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_scripts_wait_for_default_fetch_pattern_approval() {
    tokio::task::LocalSet::new()
        .run_until(
            intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
                json!({"urlPattern": "*", "requestStage": "Request"}),
                DeferredScriptContinue::Plain,
            ),
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_scripts_wait_for_script_fetch_pattern_approval() {
    tokio::task::LocalSet::new()
        .run_until(
            intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
                json!({"urlPattern": "*", "resourceType": "Script", "requestStage": "Request"}),
                DeferredScriptContinue::Plain,
            ),
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deferred_script_continue_request_applies_overrides() {
    tokio::task::LocalSet::new()
        .run_until(
            intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
                json!({"urlPattern": "*", "resourceType": "Script", "requestStage": "Request"}),
                DeferredScriptContinue::Override,
            ),
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disabling_last_fetch_session_keeps_deferred_script_request_overrides() {
    tokio::task::LocalSet::new()
        .run_until(
            intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
                json!({"urlPattern": "*", "resourceType": "Script", "requestStage": "Request"}),
                DeferredScriptContinue::OverrideThenDisable,
            ),
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilling_deferred_script_uses_rewritten_url() {
    tokio::task::LocalSet::new()
        .run_until(
            intercepted_deferred_scripts_wait_for_approval_and_preserve_order(
                json!({"urlPattern": "*", "resourceType": "Script", "requestStage": "Request"}),
                DeferredScriptContinue::OverrideThenFulfill,
            ),
        )
        .await;
}
