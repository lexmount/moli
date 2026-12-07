use super::fetch_pause_removal::{CdpSocket, attach_fetch_handler};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResponseChainDecision {
    Continue,
    Redirect,
    FulfilledRedirect,
    ReenableFirst,
    FailAtSecond,
    SupersedeAtSecond,
}

#[tokio::test]
async fn websocket_cdp_document_redirect_links_each_handlers_response_only_hop() {
    let (fixture_addr, _fixture_server) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/redirect",
                get(|| async { (axum::http::StatusCode::FOUND, [("location", "/final")]) }),
            )
            .route(
                "/final",
                get(|| async { axum::response::Html("<main>redirect landed</main>") }),
            ),
        "redirect-response-only-fetch-ids",
    );
    let redirect = format!("http://{fixture_addr}/redirect");
    let destination = format!("http://{fixture_addr}/final");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    let filters = json!({"patterns": [
        {"urlPattern": "*", "resourceType": "Document", "requestStage": "Response"},
        {"urlPattern": "*/final", "resourceType": "Document", "requestStage": "Request"},
    ]});
    let mut handlers = [
        attach_fetch_handler(&endpoint, &target.target_id, filters.clone()).await,
        attach_fetch_handler(&endpoint, &target.target_id, filters).await,
    ];
    send_cdp_command_without_wait(
        &mut driver,
        3,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": redirect}),
    )
    .await;

    let mut redirect_pauses = Vec::new();
    for (socket, session) in &mut handlers {
        let pause = pause_for(socket, session, &redirect, Some(302)).await;
        assert!(pause.get("redirectedRequestId").is_none(), "{pause:?}");
        expect_command_success(
            socket,
            3,
            session,
            "Fetch.continueResponse",
            json!({"requestId": pause["requestId"]}),
        )
        .await;
        redirect_pauses.push(pause);
    }
    assert_ne!(
        redirect_pauses[0]["requestId"],
        redirect_pauses[1]["requestId"]
    );
    assert!(redirect_pauses[0]["networkId"].is_string());

    let mut request_pauses = Vec::new();
    for ((socket, session), upstream) in handlers.iter_mut().zip(&redirect_pauses) {
        let pause = pause_for(socket, session, &destination, None).await;
        assert_eq!(
            pause["redirectedRequestId"], upstream["requestId"],
            "{pause:?}"
        );
        assert_ne!(pause["requestId"], upstream["requestId"]);
        assert_eq!(pause["networkId"], redirect_pauses[0]["networkId"]);
        expect_command_success(
            socket,
            4,
            session,
            "Fetch.continueRequest",
            json!({"requestId": pause["requestId"]}),
        )
        .await;
        request_pauses.push(pause);
    }
    for ((socket, session), request) in handlers.iter_mut().zip(&request_pauses) {
        let pause = pause_for(socket, session, &destination, Some(200)).await;
        assert_eq!(pause["requestId"], request["requestId"]);
        assert_eq!(
            pause["redirectedRequestId"], request["redirectedRequestId"],
            "{pause:?}"
        );
        assert_eq!(pause["networkId"], request["networkId"]);
        expect_command_success(
            socket,
            5,
            session,
            "Fetch.continueResponse",
            json!({"requestId": pause["requestId"]}),
        )
        .await;
    }

    let replies = recv_until_id(&mut driver, 3).await;
    let reply = replies.last().unwrap();
    assert_eq!(reply["result"]["frameId"], target.target_id, "{reply:?}");
    assert!(reply["result"]["errorText"].is_null(), "{reply:?}");
    for (socket, _) in &mut handlers {
        let _ = socket.close(None).await;
    }
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

#[tokio::test]
async fn websocket_cdp_document_response_chain_honors_each_request_override() {
    for decision in [
        ResponseChainDecision::Continue,
        ResponseChainDecision::Redirect,
        ResponseChainDecision::FulfilledRedirect,
        ResponseChainDecision::ReenableFirst,
        ResponseChainDecision::FailAtSecond,
        ResponseChainDecision::SupersedeAtSecond,
    ] {
        verify_request_overrides(decision).await;
    }
}

async fn verify_request_overrides(decision: ResponseChainDecision) {
    let (fixture_addr, _fixture_server) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/page-redirect",
                get(|| async { axum::response::Redirect::temporary("/wrong") }),
            )
            .route(
                "/page",
                get(|| async {
                    axum::response::Html("<!doctype html><main>original document</main>")
                }),
            ),
        "per-request-response-overrides",
    );
    let url = format!("http://{fixture_addr}/page");
    let redirect = format!("{url}-redirect");
    let redirected = matches!(
        decision,
        ResponseChainDecision::Redirect | ResponseChainDecision::FulfilledRedirect
    );
    let navigation_url = if redirected { &redirect } else { &url };
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut driver, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut driver, 1).await;
    let target = cdp_create_attached_target(&mut driver, 2, &context).await;
    expect_command_success(
        &mut driver,
        3,
        &target.session_id,
        "Network.enable",
        json!({}),
    )
    .await;

    let request_filter = json!({"patterns": [{"urlPattern": "*page*", "requestStage": "Request"}]});
    let (mut first, first_session) =
        attach_fetch_handler(&endpoint, &target.target_id, request_filter.clone()).await;
    let (mut second, second_session) =
        attach_fetch_handler(&endpoint, &target.target_id, request_filter.clone()).await;
    let (mut third, third_session) = attach_fetch_handler(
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
        json!({"url": navigation_url}),
    )
    .await;
    let mut redirected_ids = Vec::new();
    if redirected {
        for (socket, session) in [(&mut first, &first_session), (&mut second, &second_session)] {
            let pause = pause_for(socket, session, &redirect, None).await;
            let (method, params) = if decision == ResponseChainDecision::FulfilledRedirect
                && session == &second_session
            {
                (
                    "Fetch.fulfillRequest",
                    json!({
                        "requestId": pause["requestId"], "responseCode": 307,
                        "responseHeaders": [{"name": "Location", "value": "/wrong"}],
                    }),
                )
            } else {
                (
                    "Fetch.continueRequest",
                    json!({
                        "requestId": pause["requestId"], "interceptResponse": true,
                    }),
                )
            };
            expect_command_success(socket, 7, session, method, params).await;
            redirected_ids.push(pause["requestId"].clone());
        }
        let pause = pause_for(&mut first, &first_session, &redirect, Some(307)).await;
        assert_eq!(pause["requestId"], redirected_ids[0]);
        let original_headers = pause["responseHeaders"].as_array().unwrap();
        assert!(has_header(original_headers, "Location", "/wrong"));
        for (id, method) in [
            (8, "Fetch.getResponseBody"),
            (9, "Fetch.takeResponseBodyAsStream"),
        ] {
            let reply = send_cdp_command(
                &mut first,
                id,
                method,
                Some(&first_session),
                json!({"requestId": pause["requestId"]}),
            )
            .await;
            assert_eq!(
                reply.last().unwrap()["error"]["message"],
                "Response body is unavailable for redirects",
                "{reply:?}"
            );
        }
        expect_command_success(&mut first, 10, &first_session, "Fetch.continueResponse", json!({
            "requestId": pause["requestId"], "responseCode": 301, "responsePhrase": "Moved Permanently",
            "responseHeaders": [{"name": "Location", "value": "/page"}],
        })).await;
        if decision == ResponseChainDecision::Redirect {
            let second_pause = pause_for(&mut second, &second_session, &redirect, Some(301)).await;
            assert_eq!(second_pause["requestId"], redirected_ids[1]);
            assert_eq!(second_pause["networkId"], pause["networkId"]);
            assert!(has_header(
                second_pause["responseHeaders"].as_array().unwrap(),
                "Location",
                "/page"
            ));
            expect_command_success(
                &mut second,
                8,
                &second_session,
                "Fetch.continueRequest",
                json!({"requestId": second_pause["requestId"]}),
            )
            .await;
        }
    }
    let first_request = pause_for(&mut first, &first_session, &url, None).await;
    let network_id = &first_request["networkId"];
    assert!(network_id.is_string());
    expect_command_success(
        &mut first,
        3,
        &first_session,
        "Fetch.continueRequest",
        json!({
            "requestId": first_request["requestId"], "interceptResponse": true,
        }),
    )
    .await;
    let second_request = pause_for(&mut second, &second_session, &url, None).await;
    assert_eq!(second_request["networkId"], *network_id);
    if redirected {
        for (pause, previous_id) in [&first_request, &second_request]
            .into_iter()
            .zip(redirected_ids)
        {
            assert_ne!(pause["requestId"], previous_id);
            assert_eq!(pause["redirectedRequestId"], previous_id);
        }
    }
    if decision == ResponseChainDecision::ReenableFirst {
        expect_command_success(&mut first, 4, &first_session, "Fetch.disable", json!({})).await;
        expect_command_success(
            &mut first,
            5,
            &first_session,
            "Fetch.enable",
            request_filter,
        )
        .await;
    }
    expect_command_success(
        &mut second,
        3,
        &second_session,
        "Fetch.continueRequest",
        json!({
            "requestId": second_request["requestId"], "interceptResponse": true,
        }),
    )
    .await;

    let second_status = if decision != ResponseChainDecision::ReenableFirst {
        let pause = pause_for(&mut first, &first_session, &url, Some(200)).await;
        assert_eq!(pause["networkId"], *network_id);
        assert_eq!(pause["requestId"], first_request["requestId"]);
        expect_command_success(&mut first, 6, &first_session, "Fetch.continueResponse", json!({
            "requestId": pause["requestId"], "responseCode": 201, "responsePhrase": "Created",
            "responseHeaders": [{"name": "Content-Type", "value": "text/html"}, {"name": "X-First", "value": "one"}],
        })).await;
        201
    } else {
        200
    };
    let pause = pause_for(&mut second, &second_session, &url, Some(second_status)).await;
    assert_eq!(pause["networkId"], *network_id);
    assert_eq!(pause["requestId"], second_request["requestId"]);
    let new_document = "data:text/html,%3Cmain%3Ereplacement%20navigation%3C%2Fmain%3E";
    let succeeds = matches!(
        decision,
        ResponseChainDecision::Continue
            | ResponseChainDecision::Redirect
            | ResponseChainDecision::FulfilledRedirect
            | ResponseChainDecision::ReenableFirst
    );
    match decision {
        ResponseChainDecision::Continue
        | ResponseChainDecision::Redirect
        | ResponseChainDecision::FulfilledRedirect
        | ResponseChainDecision::ReenableFirst => {
            let mut headers = pause["responseHeaders"].as_array().unwrap().clone();
            if decision != ResponseChainDecision::ReenableFirst {
                assert!(has_header(&headers, "X-First", "one"), "{pause:?}");
            }
            headers.push(json!({"name": "X-Second", "value": "two"}));
            expect_command_success(&mut second, 4, &second_session, "Fetch.continueResponse", json!({
                "requestId": pause["requestId"], "responseCode": 202, "responsePhrase": "Accepted", "responseHeaders": headers,
            })).await;
            let last = pause_for(&mut third, &third_session, &url, Some(202)).await;
            assert_eq!(last["networkId"], *network_id);
            let headers = last["responseHeaders"].as_array().unwrap();
            assert_eq!(
                has_header(headers, "X-First", "one"),
                decision != ResponseChainDecision::ReenableFirst
            );
            assert!(has_header(headers, "X-Second", "two"), "{last:?}");
            expect_command_success(
                &mut third,
                3,
                &third_session,
                "Fetch.continueResponse",
                json!({"requestId": last["requestId"]}),
            )
            .await;
        }
        ResponseChainDecision::FailAtSecond => {
            expect_command_success(
                &mut second,
                4,
                &second_session,
                "Fetch.failRequest",
                json!({
                    "requestId": pause["requestId"], "errorReason": "Aborted",
                }),
            )
            .await;
        }
        ResponseChainDecision::SupersedeAtSecond => {
            send_cdp_command_without_wait(
                &mut driver,
                5,
                "Page.navigate",
                Some(&target.session_id),
                json!({"url": new_document}),
            )
            .await;
        }
    }

    let terminal = |event: &serde_json::Value| {
        matches!(
            event["method"].as_str(),
            Some("Network.loadingFinished" | "Network.loadingFailed")
        ) && event["params"]["requestId"] == *network_id
    };
    let mut replied = false;
    let mut finished = false;
    let mut replacement_replied = decision != ResponseChainDecision::SupersedeAtSecond;
    let mut observed = recv_until_match(&mut driver, |event| {
        replied |= event["id"] == 4;
        finished |= terminal(event);
        if event["id"] == 5 {
            assert!(
                event["result"].is_object() && event["result"].get("errorText").is_none(),
                "{event:?}"
            );
            replacement_replied = true;
        }
        replied && finished && replacement_replied
    })
    .await;
    if decision == ResponseChainDecision::FailAtSecond {
        let replacement = send_cdp_command(
            &mut driver,
            5,
            "Page.navigate",
            Some(&target.session_id),
            json!({"url": new_document}),
        )
        .await;
        assert!(
            replacement.last().unwrap()["result"]
                .get("errorText")
                .is_none(),
            "{replacement:?}"
        );
        observed.extend(replacement);
    }
    if !succeeds {
        let stale = send_cdp_command(
            &mut second,
            6,
            "Fetch.continueResponse",
            Some(&second_session),
            json!({"requestId": pause["requestId"]}),
        )
        .await;
        assert_eq!(
            stale.last().unwrap()["error"]["message"],
            "RequestNotFound",
            "{stale:?}"
        );
        let successor =
            send_cdp_command(&mut third, 6, "Browser.getVersion", None, json!({})).await;
        assert!(
            !successor
                .iter()
                .any(|event| event["method"] == "Fetch.requestPaused"
                    && event["params"]["networkId"] == *network_id),
            "{successor:?}"
        );
    }
    observed.extend(
        send_cdp_command(
            &mut driver,
            6,
            "Runtime.evaluate",
            Some(&target.session_id),
            json!({
                "expression": "document.querySelector('main').textContent", "returnByValue": true,
            }),
        )
        .await,
    );
    let expected_body = if succeeds {
        "original document"
    } else {
        "replacement navigation"
    };
    assert_eq!(
        observed.last().unwrap()["result"]["result"]["value"],
        expected_body,
        "{decision:?} {observed:?}"
    );
    let replies: Vec<_> = observed.iter().filter(|event| event["id"] == 4).collect();
    let terminals: Vec<_> = observed.iter().filter(|event| terminal(event)).collect();
    assert_eq!(
        (replies.len(), terminals.len()),
        (1, 1),
        "{decision:?} {observed:?}"
    );
    if succeeds {
        assert!(
            replies[0]["result"].is_object() && replies[0]["result"].get("errorText").is_none(),
            "{observed:?}"
        );
        assert_eq!(terminals[0]["method"], "Network.loadingFinished");
        let responses: Vec<_> = observed
            .iter()
            .filter(|event| {
                event["method"] == "Network.responseReceived"
                    && event["params"]["requestId"] == *network_id
            })
            .collect();
        assert_eq!(responses.len(), 1, "{observed:?}");
        assert_eq!(responses[0]["params"]["response"]["status"], 202);
        if redirected {
            assert_eq!(
                observed
                    .iter()
                    .filter(|event| {
                        event["method"] == "Network.requestWillBeSent"
                            && event["params"]["requestId"] == *network_id
                            && event["params"]["redirectResponse"]["status"] == 301
                            && event["params"]["request"]["url"] == url
                    })
                    .count(),
                1,
                "{observed:?}"
            );
        }
    } else {
        let (error, expected) = if decision == ResponseChainDecision::FailAtSecond {
            (&replies[0]["error"]["message"], "Aborted")
        } else {
            (&replies[0]["result"]["errorText"], "net::ERR_ABORTED")
        };
        assert_eq!(error, expected, "{decision:?} {observed:?}");
        assert_eq!(terminals[0]["method"], "Network.loadingFailed");
        assert_eq!(terminals[0]["params"]["errorText"], expected);
    }
    let _ = first.close(None).await;
    let _ = second.close(None).await;
    let _ = third.close(None).await;
    let _ = driver.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

pub(super) async fn pause_for(
    socket: &mut CdpSocket,
    session: &str,
    url: &str,
    status: Option<u16>,
) -> serde_json::Value {
    let messages = recv_until_match(socket, |event| {
        event["method"] == "Fetch.requestPaused"
            && event["sessionId"] == session
            && event["params"]["request"]["url"] == url
    })
    .await;
    let pause = messages.last().unwrap()["params"].clone();
    assert_eq!(
        pause["responseStatusCode"].as_u64(),
        status.map(u64::from),
        "{messages:?}"
    );
    pause
}

fn has_header(headers: &[serde_json::Value], name: &str, value: &str) -> bool {
    headers.iter().any(|header| {
        header["name"]
            .as_str()
            .is_some_and(|existing| existing.eq_ignore_ascii_case(name))
            && header["value"] == value
    })
}

pub(super) async fn expect_command_success(
    socket: &mut CdpSocket,
    id: u64,
    session: &str,
    method: &str,
    params: serde_json::Value,
) {
    let responses = send_cdp_command(socket, id, method, Some(session), params).await;
    assert_eq!(
        responses.last().unwrap()["result"],
        json!({}),
        "{method} {responses:?}"
    );
}
