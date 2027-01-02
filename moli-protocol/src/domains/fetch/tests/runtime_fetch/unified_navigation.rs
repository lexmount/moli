use super::fulfilled_redirects::{command, session_command};
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[path = "unified_navigation/held_response.rs"]
mod held_response;

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_main_navigation_redirect_pauses_destination_before_transport() {
    let hits = Arc::new(AtomicUsize::new(0));
    let observed_hits = hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/destination",
                get(move || async move {
                    observed_hits.fetch_add(1, Ordering::SeqCst);
                    "unexpected origin response"
                }),
            ),
        )
        .await
        .unwrap();
    });
    let start = format!("http://{addr}/redirect");
    let destination = format!("http://{addr}/destination");
    for (location, offline) in [("/destination", false), (destination.as_str(), true)] {
        let mut ctx = TestContext::new();
        let first = pause_main_fetch_navigation(&mut ctx, &start).await;
        if offline {
            ctx.process_async(json!({
                "id": 7, "method": "Network.emulateNetworkConditions", "sessionId": "SID-1",
                "params": {
                    "offline": true, "latency": 0,
                    "downloadThroughput": -1, "uploadThroughput": -1,
                },
            }))
            .await;
            ctx.expect_result(7, json!({}), Some("SID-1"));
        }
        ctx.process_async(
            json!({"id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
                "params": {"requestId": first["params"]["requestId"], "responseCode": 302,
                    "responseHeaders": [
                        {"name": "Location", "value": location},
                        {"name": "Set-Cookie", "value": "hop=destination; Path=/destination; HttpOnly"}
                    ]},
            }),
        )
        .await;
        ctx.expect_result(4, json!({}), Some("SID-1"));
        let paused = wait_for_main_redirect_pause(&mut ctx, &destination).await;
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(paused["params"]["resourceType"], "Document");
        assert_eq!(
            paused["params"]["request"]["headers"]["Cookie"],
            "hop=destination"
        );
        assert_eq!(
            paused["params"]["redirectedRequestId"],
            first["params"]["requestId"]
        );
        assert_eq!(paused["params"]["networkId"], first["params"]["networkId"]);
        let request =
            network_request_announced_before_fetch_pause_for_destination(&ctx, &destination);
        assert_eq!(
            request["params"]["requestId"],
            paused["params"]["networkId"]
        );
        assert_eq!(request["params"]["redirectResponse"]["status"], 302);
        assert_eq!(request["params"]["redirectResponse"]["url"], start);
        assert_eq!(request["params"]["initiator"]["type"], "script");
        assert!(
            request["params"]["request"]["headers"]
                .get("Cookie")
                .is_none()
        );
        assert!(request["params"].get("cookieAccessReport").is_none());
        ctx.process_async(
            json!({"id": 5, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
                "params": {"requestId": paused["params"]["requestId"], "responseCode": 200,
                    "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                    "body": STANDARD.encode("<!doctype html><title>fulfilled destination</title>")},
            }),
        )
        .await;
        ctx.expect_result(5, json!({}), Some("SID-1"));
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_async(
            json!({"id": 6, "method": "Runtime.evaluate", "sessionId": "SID-1",
                "params": {"expression": "[location.href, document.title]", "returnByValue": true},
            }),
        )
        .await;
        assert_eq!(
            take_response_by_id(&mut ctx, 6)["result"]["result"]["value"],
            json!([destination, "fulfilled destination"])
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_http_error_download_reports_response_before_failure() {
    let mut ctx = TestContext::new();
    let url = "http://example.test/missing";
    let paused = pause_main_fetch_navigation(&mut ctx, url).await;
    let network_id = &paused["params"]["networkId"];
    let root = ctx.allow_downloads(5).await;
    command(
        &mut ctx,
        4,
        "Fetch.fulfillRequest",
        json!({
            "requestId": paused["params"]["requestId"],
            "responseCode": 404,
            "responseHeaders": [{"name": "Content-Disposition", "value": "attachment"}],
            "body": STANDARD.encode("missing"),
        }),
    )
    .await;
    wait_until_scheduler_message(&mut ctx, "error document completion", |event| {
        event["method"] == "Network.loadingFinished" && event["params"]["requestId"] == *network_id
    })
    .await;
    let reply = take_response_by_id(&mut ctx, 3);
    assert_eq!(reply["result"]["isDownload"], true, "{reply}");
    assert_eq!(reply["result"]["errorText"], "net::ERR_INVALID_RESPONSE");
    let expected = [
        "Network.requestWillBeSent",
        "Network.responseReceived",
        "Network.loadingFailed",
        "Network.loadingFinished",
    ];
    let events = ctx
        .sent
        .iter()
        .filter(|event| {
            event["params"]["requestId"] == *network_id
                && event["method"]
                    .as_str()
                    .is_some_and(|method| expected.contains(&method))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        events
            .iter()
            .map(|event| event["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    let response = &events[1]["params"]["response"];
    assert_eq!(response["url"], url);
    assert_eq!(response["status"], 404);
    assert_eq!(response["headers"]["Content-Disposition"], "attachment");
    assert_eq!(
        events[2]["params"]["errorText"],
        "net::ERR_INVALID_RESPONSE"
    );
    assert!(
        !ctx.sent
            .iter()
            .any(|event| event["method"] == "Browser.downloadWillBegin")
    );
    assert!(root.path().read_dir().unwrap().next().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_no_content_download_is_canceled() {
    for (status, name, value) in [
        (204, "Content-Disposition", "attachment"),
        (205, "Content-Disposition", "attachment"),
        (204, "Content-Type", "application/octet-stream"),
        (205, "Content-Type", "application/octet-stream"),
    ] {
        let mut ctx = TestContext::new();
        let paused = pause_main_fetch_navigation(&mut ctx, "http://example.test/file").await;
        let root = ctx.allow_downloads(5).await;
        ctx.process_async(json!({
            "id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
            "params": {
                "requestId": paused["params"]["requestId"],
                "responseCode": status,
                "responseHeaders": [{"name": name, "value": value}],
                "body": "",
            },
        }))
        .await;
        ctx.expect_result(4, json!({}), Some("SID-1"));
        wait_until_scheduler_message(&mut ctx, "download result", |message| message["id"] == 3)
            .await;
        let reply = take_response_by_id(&mut ctx, 3);
        assert_eq!(reply["result"]["isDownload"], true, "{status}: {reply}");
        ctx.assert_download(&root, "file", None).await;
    }
}

#[tokio::test]
async fn continued_navigation_uses_original_mime_and_final_disposition_with_or_without_capture() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for status in [
                StatusCode::OK,
                StatusCode::NO_CONTENT,
                StatusCode::RESET_CONTENT,
            ] {
                for capture in [false, true] {
                    check_continued_navigation(status, capture, "image/svg+xml", true).await;
                    check_continued_navigation(status, capture, "image/svg+xml", false).await;
                    check_continued_navigation(status, capture, "application/octet-stream", false)
                        .await;
                }
            }
        })
        .await;
}

async fn check_continued_navigation(
    status: StatusCode,
    capture: bool,
    mime: &'static str,
    attachment: bool,
) {
    let binary = mime == "application/octet-stream";
    let download = binary || attachment;
    let document = !download && status == StatusCode::OK;
    let gate_body = !capture && !document;
    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg"><title>figure</title></svg>"#;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/figure.svg", listener.local_addr().unwrap());
    let (release, body) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 2048]).await.unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            SVG.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        if !gate_body || body.await.is_ok() {
            let _ = stream.write_all(SVG.as_bytes()).await;
        }
    });

    let mut ctx = TestContext::new();
    ctx.enable_background_navigation_scheduler_for_test();
    let pause = pause_main_navigation_with_fetch(
        &mut ctx,
        &url,
        json!({
            "patterns": [{"requestStage": "Response", "resourceType": "Document"}],
        }),
    )
    .await;
    let root = ctx.allow_downloads(6).await;
    assert_eq!(pause["params"]["responseStatusCode"], 200);
    let request = &pause["params"]["requestId"];
    if capture {
        ctx.process_and_wait_for_response_async(json!({
            "id": 4, "method": "Fetch.getResponseBody", "sessionId": "SID-1",
            "params": {"requestId": request},
        }))
        .await;
        let captured = take_response_by_id(&mut ctx, 4);
        let result = &captured["result"];
        let body = result["body"].as_str().unwrap();
        if result["base64Encoded"] == true {
            assert_eq!(STANDARD.decode(body).unwrap(), SVG.as_bytes());
        } else {
            assert_eq!(body, SVG);
        }
    }
    let headers = if attachment {
        json!([{"name": "Content-Disposition", "value": "attachment; filename=figure.svg"}])
    } else {
        let replacement = if binary {
            "image/svg+xml"
        } else {
            "application/octet-stream"
        };
        json!([{"name": "Content-Type", "value": replacement}])
    };
    ctx.process_and_wait_for_response_async(json!({
        "id": 5, "method": "Fetch.continueResponse", "sessionId": "SID-1",
        "params": {
            "requestId": request, "responseCode": status.as_u16(),
            "responsePhrase": status.canonical_reason().unwrap(),
            "responseHeaders": headers,
        }
    }))
    .await;
    ctx.expect_result(5, json!({}), Some("SID-1"));
    wait_until_scheduler_message(&mut ctx, "download result", |message| message["id"] == 3).await;
    let reply = take_response_by_id(&mut ctx, 3);
    assert!(reply["error"].is_null(), "{reply}");
    if document {
        assert_ne!(reply["result"]["isDownload"], true);
        assert!(reply["result"]["errorText"].is_null(), "{reply}");
    } else {
        assert_eq!(
            reply["result"]["isDownload"], download,
            "{status} {mime}: {reply}"
        );
        assert_eq!(reply["result"]["errorText"], "net::ERR_ABORTED");
    }
    // A streaming transfer must outlive the aborted document navigation.
    if gate_body {
        release.send(()).unwrap();
    }
    if document {
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_async(json!({
            "id": 7, "method": "Runtime.evaluate", "sessionId": "SID-1",
            "params": {"expression": "[document.contentType, document.documentElement.namespaceURI]", "returnByValue": true}
        })).await;
        assert_eq!(
            take_response_by_id(&mut ctx, 7)["result"]["result"]["value"],
            json!(["image/svg+xml", "http://www.w3.org/2000/svg"])
        );
    }
    if download {
        ctx.assert_download(
            &root,
            "figure.svg",
            (status == StatusCode::OK).then_some(SVG.as_bytes()),
        )
        .await;
    }
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn attachment_redirect_advances_before_body_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let start = format!("http://{addr}/redirect");
    let destination = format!("http://{addr}/destination");
    let (release, body) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let _ = stream.read(&mut [0; 2048]).await.unwrap();
        stream
            .write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /destination\r\n\
                  Content-Disposition: attachment\r\nContent-Type: image/svg+xml; charset=windows-1252\r\nContent-Length: 64\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let _ = body.await;
    });
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut ctx = TestContext::new();
            ctx.enable_background_navigation_scheduler_for_test();
            let response = pause_main_navigation_with_fetch(
                &mut ctx,
                &start,
                json!({"patterns": [
                    {"urlPattern": "*/redirect", "requestStage": "Response"},
                    {"urlPattern": "*/destination", "requestStage": "Request"},
                ]}),
            )
            .await;
            assert_eq!(response["params"]["responseStatusCode"], 302);
            command(
                &mut ctx,
                4,
                "Fetch.continueResponse",
                json!({
                    "requestId": response["params"]["requestId"],
                    "responseCode": 302,
                    "responsePhrase": "Found",
                    "responseHeaders": [
                        {"name": "Content-Type", "value": "text/html; charset=utf-8"},
                        {"name": "Content-Disposition", "value": "attachment"},
                        {"name": "Location", "value": "/destination"},
                    ],
                }),
            )
            .await;
            let paused = wait_for_main_redirect_pause(&mut ctx, &destination).await;
            assert_eq!(
                paused["params"]["networkId"],
                response["params"]["networkId"]
            );
            let request =
                network_request_announced_before_fetch_pause_for_destination(&ctx, &destination);
            assert_eq!(request["params"]["redirectResponse"]["status"], 302);
            let redirect = &request["params"]["redirectResponse"];
            assert_eq!(redirect["url"], start);
            assert_eq!(redirect["mimeType"], "image/svg+xml");
            assert_eq!(redirect["charset"], "windows-1252");
            assert_eq!(
                redirect["headers"]["Content-Type"],
                "text/html; charset=utf-8"
            );
            command(
                &mut ctx,
                5,
                "Fetch.fulfillRequest",
                json!({
                    "requestId": paused["params"]["requestId"],
                    "responseCode": 200,
                    "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                    "body": STANDARD.encode("<title>destination</title>"),
                }),
            )
            .await;
            wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
            let reply = take_response_by_id(&mut ctx, 3);
            assert!(reply["error"].is_null(), "{reply}");
            assert_ne!(reply["result"]["isDownload"], true, "{reply}");
            assert!(reply["result"]["errorText"].is_null(), "{reply}");
            let mut responses = ctx.sent.iter().filter(|event| {
                event["method"] == "Network.responseReceived"
                    && event["params"]["requestId"] == paused["params"]["networkId"]
            });
            let final_response = &responses.next().unwrap()["params"]["response"];
            assert_eq!(final_response["url"], destination);
            assert_eq!(final_response["status"], 200);
            assert!(responses.next().is_none());
        })
        .await;
    release.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_main_navigation_without_location_commits_response() {
    let mut ctx = TestContext::new();
    let url = "http://example.test/without-location";
    let paused = pause_main_fetch_navigation(&mut ctx, url).await;
    ctx.process_async(json!({
        "id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
        "params": {
            "requestId": paused["params"]["requestId"],
            "responseCode": 302,
            "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
            "body": STANDARD.encode("<!doctype html><title>final response</title>"),
        },
    }))
    .await;
    ctx.expect_result(4, json!({}), Some("SID-1"));
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    ctx.process_async(json!({
        "id": 5, "method": "Runtime.evaluate", "sessionId": "SID-1",
        "params": {"expression": "[location.href, document.title]", "returnByValue": true},
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 5)["result"]["result"]["value"],
        json!([url, "final response"])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn fulfilled_main_navigation_with_invalid_location_reports_redirect_error() {
    let mut ctx = TestContext::new();
    let paused = pause_main_fetch_navigation(&mut ctx, "http://example.test/invalid").await;
    ctx.process_async(json!({
        "id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
        "params": {
            "requestId": paused["params"]["requestId"],
            "responseCode": 302,
            "responseHeaders": [{"name": "Location", "value": "http://["}],
        },
    }))
    .await;
    let network_id = &paused["params"]["networkId"];
    wait_until_scheduler_message(&mut ctx, "invalid redirect failure", |event| {
        event["method"] == "Network.loadingFailed"
            && event["params"]["requestId"] == *network_id
            && event["params"]["errorText"]
                .as_str()
                .is_some_and(|text| text.contains("failed to resolve redirect location"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continued_redirect_hop_applies_request_edits_before_following_again() {
    for with_bidi in [false, true] {
        continue_redirect_with_request_edits(with_bidi).await;
    }
}

async fn continue_redirect_with_request_edits(with_bidi: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (observed, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new().route(
        "/wire",
        any(
            move |method: Method, headers: axum::http::HeaderMap, body: bytes::Bytes| {
                let observed = observed.clone();
                async move {
                    observed.send((method, headers, body)).unwrap();
                    (StatusCode::TEMPORARY_REDIRECT, [("location", "/final")])
                }
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut ctx = TestContext::new();
    let start = pause_main_fetch_navigation(&mut ctx, &format!("http://{addr}/start")).await;
    let paused_url = format!("http://{addr}/paused");
    let wire_url = format!("http://{addr}/wire");
    let bidi_context = AutomationContext {
        protocol: FrontendProtocol::WebDriverBidi,
        session_id: Some(DevToolsSessionId::from("BIDI-SID")),
        target_id: Some(DevToolsTargetId::from("TID-1")),
        browser_context_id: None,
    };
    if with_bidi {
        ctx.execute_automation_command_through_renderer_fence_for_test(
            AutomationCommand::AddNetworkIntercept(DevToolsAddNetworkInterceptCommand {
                context: bidi_context.clone(),
                intercept_id: DevToolsNetworkInterceptId::from("redirect-request"),
                phases: vec![DevToolsNetworkInterceptPhase::BeforeRequestSent],
                url_patterns: vec![DevToolsNetworkInterceptPattern {
                    url_pattern: paused_url.clone(),
                }],
            }),
        )
        .await
        .expect("add the BiDi request interceptor");
    }
    ctx.process_async(json!({
        "id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
        "params": {
            "requestId": start["params"]["requestId"], "responseCode": 302,
            "responseHeaders": [{"name": "Location", "value": "/paused"}],
        },
    }))
    .await;
    ctx.expect_result(4, json!({}), Some("SID-1"));
    let paused = wait_for_main_redirect_pause(&mut ctx, &paused_url).await;
    let upload = b"binary\x00\xff";
    ctx.process_async(json!({
        "id": 5, "method": "Fetch.continueRequest", "sessionId": "SID-1",
        "params": {
            "requestId": paused["params"]["requestId"], "url": wire_url,
            "method": "POST", "postData": STANDARD.encode(upload),
            "headers": [{"name": "x-current-hop", "value": "temporary"}],
        },
    }))
    .await;
    ctx.expect_result(5, json!({}), Some("SID-1"));
    if with_bidi {
        let bidi = wait_for_request_paused_on_session(
            &mut ctx,
            "BIDI-SID",
            &wire_url,
            Some("Document"),
            "chained navigation pause",
        )
        .await;
        assert_eq!(bidi["params"]["request"]["method"], "POST");
        assert_eq!(
            bidi["params"]["request"]["headers"]["x-current-hop"],
            "temporary"
        );
        let request_id = bidi["params"]["requestId"].as_str().unwrap();
        let result = ctx
            .execute_automation_command_through_renderer_fence_for_test(
                AutomationCommand::ContinueInterceptedRequest(
                    DevToolsContinueInterceptedRequestCommand {
                        context: bidi_context,
                        request_id: DevToolsRequestId::from(request_id),
                        url: None,
                        method: None,
                        post_data: None,
                        headers: Some(
                            vec![("x-current-hop".to_owned(), "persistent".to_owned())].into(),
                        ),
                        intercept_response: None,
                    },
                ),
            )
            .await
            .expect("BiDi continues the edited navigation");
        assert_eq!(result, AutomationResult::Empty);
    }
    let end = wait_for_main_redirect_pause(&mut ctx, &format!("http://{addr}/final")).await;
    let (method, headers, body) = requests.try_recv().expect("overridden request on the wire");
    assert_eq!(method, Method::POST);
    assert_eq!(
        headers["x-current-hop"],
        if with_bidi { "persistent" } else { "temporary" }
    );
    assert_eq!(body.as_ref(), upload);
    assert_eq!(end["params"]["request"]["method"], "POST");
    assert_eq!(
        end["params"]["request"]["headers"]["x-current-hop"],
        if with_bidi {
            json!("persistent")
        } else {
            Value::Null
        },
    );

    ctx.process_async(json!({
        "id": 6, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
        "params": {
            "requestId": end["params"]["requestId"], "responseCode": 200,
            "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
            "body": STANDARD.encode("<!doctype html><title>done</title>"),
        },
    }))
    .await;
    ctx.expect_result(6, json!({}), Some("SID-1"));
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn later_navigation_handler_can_edit_a_restarted_redirect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (observed, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new()
        .route(
            "/start",
            get(|| async { (StatusCode::FOUND, [("location", "/target")]) }),
        )
        .route(
            "/target",
            any(move |method: Method, body: bytes::Bytes| async move {
                observed.send((method, body)).unwrap();
                ([("content-type", "text/html")], "<title>done</title>")
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let source = format!("http://{addr}/start");
    let target = format!("http://{addr}/target");
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut ctx = TestContext::new();
            ctx.enable_background_navigation_scheduler_for_test();
            let start = pause_main_fetch_navigation(&mut ctx, &source).await;
            ctx.with_fixture(|conn| {
                assert!(
                    conn.browser_context
                        .as_mut()
                        .unwrap()
                        .assign_attached_session_to_target("TID-1", "SID-2".into())
                );
            });
            session_command(&mut ctx, "SID-2", 7, "Fetch.enable", json!({})).await;
            session_command(
                &mut ctx,
                "SID-1",
                8,
                "Fetch.continueRequest",
                json!({"requestId": start["params"]["requestId"]}),
            )
            .await;
            let pause = wait_for_request_paused_on_session(
                &mut ctx,
                "SID-1",
                &target,
                Some("Document"),
                "HTTP redirect pause",
            )
            .await;
            session_command(
                &mut ctx,
                "SID-1",
                9,
                "Fetch.continueRequest",
                json!({
                    "requestId": pause["params"]["requestId"], "url": target,
                    "method": "POST", "postData": STANDARD.encode("first"),
                }),
            )
            .await;
            let pause = wait_for_request_paused_on_session(
                &mut ctx,
                "SID-2",
                &target,
                Some("Document"),
                "restarted navigation pause",
            )
            .await;
            session_command(
                &mut ctx,
                "SID-2",
                10,
                "Fetch.continueRequest",
                json!({
                    "requestId": pause["params"]["requestId"],
                    "method": "PUT", "postData": STANDARD.encode("second"),
                }),
            )
            .await;
            wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
            let (method, body) = requests
                .try_recv()
                .expect("restarted navigation on the wire");
            assert_eq!(method, Method::PUT);
            assert_eq!(body.as_ref(), b"second");
        })
        .await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn continued_navigation_redirect_uses_the_request_origin_cookies_and_upload_rules() {
    tokio::task::LocalSet::new()
        .run_until(continued_navigation_redirect_cookie_and_header_contract())
        .await;
}

async fn continued_navigation_redirect_cookie_and_header_contract() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (observed, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let post = observed.clone();
    let router = Router::new()
        .route(
            "/source",
            get(|| async { ([("content-type", "text/html")], "<title>source</title>") }),
        )
        .route(
            "/post",
            any(move |method: Method, headers: HeaderMap| async move {
                post.send((method, headers)).unwrap();
                (StatusCode::SEE_OTHER, [("location", "/done")])
            }),
        )
        .route(
            "/done",
            any(move |method: Method, headers: HeaderMap| async move {
                observed.send((method, headers)).unwrap();
                ([("content-type", "text/html")], "<title>done</title>")
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut ctx = TestContext::new();
    ctx.enable_background_navigation_scheduler_for_test();
    let source_origin = format!("http://localhost:{}", addr.port());
    let post_url = format!("http://{addr}/post");
    with_loaded_http_document(
        &mut ctx,
        &format!("{source_origin}/source"),
        "SID-1",
        "TID-1",
    )
    .await;
    enable_runtime_async(&mut ctx, "SID-1", 1).await;
    ctx.sent.clear();
    ctx.process_async(json!({"id": 2, "method": "Fetch.enable", "sessionId": "SID-1"}))
        .await;
    ctx.expect_result(2, json!({}), Some("SID-1"));
    ctx.process_async(json!({
        "id": 3, "method": "Runtime.evaluate", "sessionId": "SID-1",
        "params": {"expression": "location.assign('/start')"},
    }))
    .await;
    let start = wait_for_request_paused(
        &mut ctx,
        &format!("{source_origin}/start"),
        "document-initiated navigation pause",
    )
    .await;
    ctx.process_async(json!({
        "id": 4, "method": "Network.setCookie", "sessionId": "SID-1",
        "params": {"name": "session", "value": "lax", "url": post_url, "sameSite": "Lax"},
    }))
    .await;
    ctx.expect_result(4, json!({"success": true}), Some("SID-1"));
    ctx.process_and_wait_for_response_async(json!({
        "id": 5, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
        "params": {
            "requestId": start["params"]["requestId"], "responseCode": 302,
            "responseHeaders": [{"name": "Location", "value": post_url}],
        },
    }))
    .await;
    ctx.expect_result(5, json!({}), Some("SID-1"));
    let paused = wait_for_main_redirect_pause(&mut ctx, &post_url).await;
    ctx.process_and_wait_for_response_async(json!({
        "id": 6, "method": "Fetch.continueRequest", "sessionId": "SID-1",
        "params": {
            "requestId": paused["params"]["requestId"], "method": "POST",
            "postData": STANDARD.encode("payload"),
            "headers": [
                {"name": "Origin", "value": "http://override.test"},
                {"name": "Content-Type", "value": "text/plain"},
            ],
        },
    }))
    .await;
    ctx.expect_result(6, json!({}), Some("SID-1"));
    let next = wait_for_main_redirect_pause(&mut ctx, &format!("http://{addr}/done")).await;
    let (method, headers) = requests.try_recv().expect("cross-site POST");
    assert_eq!(method, Method::POST);
    assert_eq!(headers["origin"], "null");
    assert!(!headers.contains_key("cookie"));
    assert_eq!(headers["content-type"], "text/plain");

    ctx.process_and_wait_for_response_async(json!({
        "id": 7, "method": "Fetch.continueRequest", "sessionId": "SID-1",
        "params": {
            "requestId": next["params"]["requestId"],
            "method": "POST",
            "postData": STANDARD.encode("payload"),
            "headers": [
                {"name": "Content-Type", "value": "text/plain"},
                {"name": "Content-Length", "value": "7"},
                {"name": "X-Continue", "value": "yes"},
            ],
        },
    }))
    .await;
    ctx.expect_result(7, json!({}), Some("SID-1"));
    let final_url = format!("http://{addr}/done");
    wait_until_scheduler_message(&mut ctx, "rewritten navigation response", |event| {
        event["method"] == "Network.responseReceived"
            && event["params"]["response"]["url"] == final_url
    })
    .await;
    let (method, headers) = requests.try_recv().expect("rewritten GET");
    assert_eq!(method, Method::GET);
    assert_eq!(headers["cookie"], "session=lax");
    assert_eq!(headers["x-continue"], "yes");
    assert!(!headers.contains_key("content-type"));
    assert!(!headers.contains_key("content-length"));
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_navigation_events_report_the_document_or_link_referrer_policy() {
    tokio::task::LocalSet::new().run_until(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen, mut referrers) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new()
            .route("/source", get(|| async {
                (
                    [(CONTENT_TYPE.as_str(), "text/html")],
                    r#"<meta name="referrer" content="origin"><a id="next" href="/destination" referrerpolicy="no-referrer">Next</a>"#,
                )
            }))
            .route("/destination", get(move |headers: HeaderMap| async move {
                let referrer = headers.get("referer").map(|value| value.to_str().unwrap().to_owned());
                seen.send(referrer).unwrap();
                ([(CONTENT_TYPE.as_str(), "text/html")], "<title>destination</title>")
            }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let source = format!("http://{addr}/source");
        let destination = format!("http://{addr}/destination");
        let origin = format!("http://{addr}/");

        for (expression, policy, referrer) in [
            ("location.assign('/destination')", "origin", Some(origin.as_str())),
            ("document.getElementById('next').click()", "no-referrer", None),
        ] {
            let mut ctx = TestContext::new();
            ctx.enable_background_navigation_scheduler_for_test();
            with_loaded_http_document(&mut ctx, &source, "SID-1", "TID-1").await;
            enable_runtime_async(&mut ctx, "SID-1", 1).await;
            ctx.sent.clear();
            ctx.process_async(json!({"id": 2, "method": "Fetch.enable", "sessionId": "SID-1"})).await;
            ctx.expect_result(2, json!({}), Some("SID-1"));
            ctx.process_async(json!({
                "id": 3, "method": "Runtime.evaluate", "sessionId": "SID-1",
                "params": {"expression": expression},
            })).await;
            let pause = wait_for_request_paused(&mut ctx, &destination, "renderer navigation pause").await;
            let start = ctx.sent.iter().find(|event| {
                event["method"] == "Network.requestWillBeSent"
                    && event["params"]["requestId"] == pause["params"]["networkId"]
                    && event["params"]["request"]["url"] == destination
            }).expect("initial Network request for the document pause");
            assert_eq!(start["params"]["type"], "Document");
            for event in [&pause, start] {
                assert_eq!(event["params"]["request"]["initialPriority"], "VeryHigh");
                assert_eq!(event["params"]["request"]["referrerPolicy"], policy);
            }
            ctx.process_and_wait_for_response_async(json!({
                "id": 4, "method": "Fetch.continueRequest", "sessionId": "SID-1",
                "params": {"requestId": pause["params"]["requestId"]},
            })).await;
            ctx.expect_result(4, json!({}), Some("SID-1"));
            wait_until_scheduler_message(&mut ctx, "renderer navigation response", |event| {
                event["method"] == "Network.responseReceived"
                    && event["params"]["response"]["url"] == destination
            }).await;
            assert_eq!(referrers.try_recv().unwrap().as_deref(), referrer);
        }
        server.abort();
    }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn main_navigation_redirects_emit_extra_info_even_if_destination_is_aborted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/redirect",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [
                        ("location", "/destination"),
                        ("x-wire-response", "redirect"),
                    ],
                )
            }),
        )
        .route(
            "/destination",
            get(|| async {
                (
                    [
                        ("content-type", "text/html"),
                        ("x-wire-response", "destination"),
                    ],
                    "<!doctype html><title>real destination</title>",
                )
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let start = format!("http://{addr}/redirect");
    let destination = format!("http://{addr}/destination");

    for (synthetic_first, abort_destination) in [(true, false), (false, false), (false, true)] {
        let mut ctx = TestContext::new();
        let first = pause_main_fetch_navigation(&mut ctx, &start).await;
        let expected_wire_hop = if synthetic_first {
            "destination"
        } else {
            "redirect"
        };
        let fulfilled_redirect = json!({
            "id": 4, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
            "params": {
                "requestId": first["params"]["requestId"], "responseCode": 302,
                "responseHeaders": [{"name": "Location", "value": "/destination"}],
            },
        });
        let network_hop = |id, paused: &Value| {
            json!({
                "id": id, "method": "Fetch.continueRequest", "sessionId": "SID-1",
                "params": {
                    "requestId": paused["params"]["requestId"],
                    "headers": [{"name": "x-wire-request", "value": expected_wire_hop}],
                },
            })
        };
        ctx.process_async(if synthetic_first {
            fulfilled_redirect
        } else {
            network_hop(4, &first)
        })
        .await;
        ctx.expect_result(4, json!({}), Some("SID-1"));
        let paused = wait_for_main_redirect_pause(&mut ctx, &destination).await;
        let redirect =
            network_request_announced_before_fetch_pause_for_destination(&ctx, &destination);
        assert_eq!(redirect["params"]["redirectHasExtraInfo"], !synthetic_first);
        for method in [
            "Network.requestWillBeSentExtraInfo",
            "Network.responseReceivedExtraInfo",
        ] {
            let count = ctx
                .sent
                .iter()
                .take_while(|event| *event != &paused)
                .filter(|event| {
                    event["method"] == method
                        && event["sessionId"] == "SID-1"
                        && event["params"]["requestId"] == first["params"]["networkId"]
                })
                .count();
            assert_eq!(
                count,
                usize::from(!synthetic_first),
                "{method} before pause"
            );
        }
        let fulfilled_destination = json!({
            "id": 5, "method": "Fetch.fulfillRequest", "sessionId": "SID-1",
            "params": {
                "requestId": paused["params"]["requestId"], "responseCode": 200,
                "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
                "body": STANDARD.encode("<!doctype html><title>fulfilled destination</title>"),
            },
        });
        ctx.process_async(if abort_destination {
            json!({
                "id": 5, "method": "Fetch.failRequest", "sessionId": "SID-1",
                "params": {"requestId": paused["params"]["requestId"], "errorReason": "Aborted"},
            })
        } else if synthetic_first {
            network_hop(5, &paused)
        } else {
            fulfilled_destination
        })
        .await;
        ctx.expect_result(5, json!({}), Some("SID-1"));
        if abort_destination {
            ctx.expect_error(3, -32000, "Aborted");
        } else {
            wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        }

        let navigation_events = |method: &str| {
            ctx.sent
                .iter()
                .filter(|event| {
                    event["method"] == method
                        && event["sessionId"] == "SID-1"
                        && event["params"]["requestId"] == first["params"]["networkId"]
                })
                .collect::<Vec<_>>()
        };
        let request_extras = navigation_events("Network.requestWillBeSentExtraInfo");
        assert_eq!(request_extras.len(), 1, "{request_extras:?}");
        assert_eq!(
            request_extras[0]["params"]["headers"]["x-wire-request"],
            expected_wire_hop
        );
        let response_extras = navigation_events("Network.responseReceivedExtraInfo");
        assert_eq!(response_extras.len(), 1, "{response_extras:?}");
        assert_eq!(
            response_extras[0]["params"]["statusCode"],
            if synthetic_first { 200 } else { 302 }
        );
        assert_eq!(
            response_extras[0]["params"]["headers"]["x-wire-response"],
            expected_wire_hop
        );
        let responses = navigation_events("Network.responseReceived");
        assert_eq!(
            responses.len(),
            usize::from(!abort_destination),
            "{responses:?}"
        );
        if let Some(response) = responses.first() {
            assert_eq!(response["params"]["response"]["url"], destination);
            assert_eq!(response["params"]["hasExtraInfo"], synthetic_first);
        }
    }
    server.abort();
}

#[tokio::test]
async fn request_stage_no_content_navigation_publishes_network_metadata_once() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route("/empty", get(|| async { StatusCode::NO_CONTENT }))
        .route("/reset", get(|| async { StatusCode::RESET_CONTENT }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    tokio::task::LocalSet::new()
        .run_until(async {
            for (path, status) in [("/empty", 204), ("/reset", 205)] {
                let mut ctx = TestContext::new();
                ctx.enable_background_navigation_scheduler_for_test();
                let paused =
                    pause_main_fetch_navigation(&mut ctx, &format!("http://{addr}{path}")).await;
                let network_id = &paused["params"]["networkId"];
                ctx.process_and_wait_for_response_async(json!({
                    "id": 4, "method": "Fetch.continueRequest", "sessionId": "SID-1",
                    "params": {"requestId": paused["params"]["requestId"]},
                }))
                .await;
                ctx.expect_result(4, json!({}), Some("SID-1"));
                wait_until_scheduler_message(
                    &mut ctx,
                    "no-content navigation completion",
                    |event| {
                        event["method"] == "Network.loadingFailed"
                            && event["params"]["requestId"] == *network_id
                    },
                )
                .await;

                for (method, status_path) in [
                    ("Network.requestWillBeSentExtraInfo", None),
                    (
                        "Network.responseReceivedExtraInfo",
                        Some("/params/statusCode"),
                    ),
                    ("Network.responseReceived", Some("/params/response/status")),
                ] {
                    let events = ctx
                        .sent
                        .iter()
                        .filter(|event| {
                            event["method"] == method && event["params"]["requestId"] == *network_id
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(events.len(), 1, "HTTP {status}, {method}: {events:?}");
                    if let Some(path) = status_path {
                        assert_eq!(events[0].pointer(path), Some(&json!(status)));
                    }
                }
            }
        })
        .await;
    server.abort();
}

async fn pause_main_fetch_navigation(ctx: &mut TestContext, url: &str) -> Value {
    pause_main_navigation_with_fetch(ctx, url, json!({})).await
}

async fn pause_main_navigation_with_fetch(
    ctx: &mut TestContext,
    url: &str,
    params: Value,
) -> Value {
    ctx.with_fixture(|conn| {
        conn.install_browser_context_fixture_for_test(attached_browser_context());
    });
    command(ctx, 1, "Network.enable", json!({})).await;
    command(ctx, 2, "Fetch.enable", params).await;
    ctx.process_async(json!({
        "id": 3, "method": "Page.navigate", "sessionId": "SID-1", "params": {"url": url},
    }))
    .await;
    wait_for_request_paused(ctx, url, "original navigation pause").await
}

async fn wait_for_main_redirect_pause(ctx: &mut TestContext, destination: &str) -> Value {
    let is_destination_pause = |event: &Value| {
        event["method"] == "Fetch.requestPaused" && event["params"]["request"]["url"] == destination
    };
    wait_until_scheduler_message(ctx, "redirect destination pause", |event| {
        is_destination_pause(event) || event["method"] == "Page.frameStoppedLoading"
    })
    .await;
    ctx.sent
        .iter()
        .find(|event| is_destination_pause(event))
        .cloned()
        .unwrap_or_else(|| panic!("navigation completed without pausing redirect to {destination}"))
}

fn network_request_announced_before_fetch_pause_for_destination<'a>(
    ctx: &'a TestContext,
    destination: &str,
) -> &'a Value {
    ctx.sent
        .iter()
        .take_while(|event| {
            event["method"] != "Fetch.requestPaused"
                || event["params"]["request"]["url"] != destination
        })
        .find(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["request"]["url"] == destination
        })
        .expect("destination Network request before its Fetch pause")
}

#[derive(Clone, Copy, Debug)]
enum NavigationEntry {
    Main,
    Frame,
    Popup,
}

async fn begin_intercepted_navigation(
    ctx: &mut TestContext,
    entry: NavigationEntry,
    url: &str,
    pattern: Value,
) -> String {
    enable_runtime_async(ctx, "SID-1", 41_000).await;
    let session = if matches!(entry, NavigationEntry::Popup) {
        ctx.enable_background_navigation_scheduler_for_test();
        ctx.process_async(json!({"id":41_001,"method":"Target.setAutoAttach",
            "params":{"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}}))
            .await;
        ctx.expect_result(41_001, json!({}), None);
        let (_, session) = open_auto_attached_popup_from_session(ctx, 41_002, "SID-1", url).await;
        ctx.process_async(json!({"id":41_003,"method":"Network.enable","sessionId":session}))
            .await;
        ctx.expect_result(41_003, json!({}), Some(&session));
        ctx.process_async(json!({"id":41_004,"method":"Page.enable","sessionId":session}))
            .await;
        ctx.expect_result(41_004, json!({}), Some(&session));
        session
    } else {
        "SID-1".to_owned()
    };
    ctx.sent.clear();
    ctx.process_async(
        json!({"id":41_005,"method":"Fetch.enable","sessionId":session,
        "params":{"patterns":[pattern]}}),
    )
    .await;
    ctx.expect_result(41_005, json!({}), Some(&session));
    let (method, params) = match entry {
        NavigationEntry::Main => ("Page.navigate", json!({"url":url})),
        NavigationEntry::Frame => (
            "Runtime.evaluate",
            json!({
                "expression": format!("document.querySelector('iframe').src = {url:?}")
            }),
        ),
        NavigationEntry::Popup => ("Runtime.runIfWaitingForDebugger", json!({})),
    };
    ctx.process_async(json!({"id":41_006,"method":method,"sessionId":session,"params":params}))
        .await;
    session
}

async fn navigation_redirect_contract(entry: NavigationEntry, fail: bool) {
    let hits = Arc::new(AtomicUsize::new(0));
    let observed_hits = hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/page",
            get(|| async {
                (
                    [(CONTENT_TYPE.as_str(), "text/html")],
                    "<!doctype html><body>opener<iframe></iframe></body>",
                )
            }),
        )
        .route(
            "/redirect",
            get(|| async { (StatusCode::FOUND, [("location", "/destination")]) }),
        )
        .route(
            "/destination",
            get(move || {
                let hits = observed_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        [(CONTENT_TYPE.as_str(), "text/html")],
                        "<!doctype html><title>destination</title><body>shared navigation</body>",
                    )
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut ctx = TestContext::new();
    with_loaded_http_document(&mut ctx, &format!("http://{addr}/page"), "SID-1", "TID-1").await;
    let redirect = format!("http://{addr}/redirect");
    let destination = format!("http://{addr}/destination");
    let session = begin_intercepted_navigation(
        &mut ctx,
        entry,
        &redirect,
        json!({"urlPattern":"*/destination","resourceType":"Document"}),
    )
    .await;
    crate::testing::wait_until_scheduler_message(
        &mut ctx,
        "destination redirect must pause for every navigation entry",
        |event| {
            event["method"] == "Fetch.requestPaused"
                && event["sessionId"] == session
                && event["params"]["request"]["url"] == destination
                && event["params"]["resourceType"] == "Document"
        },
    )
    .await;
    let paused = ctx
        .sent
        .iter()
        .find(|event| {
            event["method"] == "Fetch.requestPaused"
                && event["sessionId"] == session
                && event["params"]["request"]["url"] == destination
        })
        .unwrap()
        .clone();
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "{entry:?} sent a redirect destination before interception"
    );
    assert!(
        paused["params"]["redirectedRequestId"].is_string(),
        "{entry:?} must retain the hidden first-hop Fetch ID: {paused}"
    );
    let network_id = paused["params"]["networkId"].as_str().unwrap().to_owned();
    assert!(
        ctx.sent
            .iter()
            .any(|event| event["method"] == "Network.requestWillBeSent"
                && event["params"]["requestId"] == network_id
                && event["params"]["request"]["url"] == destination
                && event["params"]["redirectResponse"]["status"] == 302),
        "{entry:?}: redirect Network event must precede pause: {:?}",
        ctx.sent
    );
    let (method, params) = if fail {
        (
            "Fetch.failRequest",
            json!({"requestId":paused["params"]["requestId"],"errorReason":"BlockedByClient"}),
        )
    } else {
        (
            "Fetch.continueRequest",
            json!({"requestId":paused["params"]["requestId"]}),
        )
    };
    ctx.process_async(json!({"id":41_007,"method":method,"sessionId":session,"params":params}))
        .await;
    ctx.expect_result(41_007, json!({}), Some(&session));
    wait_until_message(
        &mut ctx,
        session.as_str(),
        "one navigation Network terminal",
        |event| {
            matches!(
                event["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && event["params"]["requestId"] == network_id
        },
    )
    .await;
    let error_document = fail && !matches!(entry, NavigationEntry::Frame);
    if error_document {
        wait_until_message(
            &mut ctx,
            session.as_str(),
            "error Document loadingFinished",
            |event| {
                event["method"] == "Network.loadingFinished"
                    && event["params"]["requestId"] == network_id
            },
        )
        .await;
    }
    let terminals = ctx
        .sent
        .iter()
        .filter(|event| {
            matches!(
                event["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && event["params"]["requestId"] == network_id
        })
        .collect::<Vec<_>>();
    assert_eq!(
        terminals.len(),
        if error_document { 2 } else { 1 },
        "{entry:?}: one request terminal, plus the error Document load when committed"
    );
    assert_eq!(
        terminals[0]["method"],
        if fail {
            "Network.loadingFailed"
        } else {
            "Network.loadingFinished"
        }
    );
    if error_document {
        assert_eq!(terminals[1]["method"], "Network.loadingFinished");
    }
    assert_eq!(hits.load(Ordering::SeqCst), usize::from(!fail));
    let redirects = ctx
        .sent
        .iter()
        .filter(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["requestId"] == network_id
                && event["params"]["request"]["url"] == destination
        })
        .count();
    assert_eq!(
        redirects, 1,
        "{entry:?}: redirect must not be announced again at completion"
    );
    if fail && matches!(entry, NavigationEntry::Main) {
        // A failed main request commits an error Document and reports its
        // network error in the navigation result, rather than cancelling.
        wait_until_message(
            &mut ctx,
            session.as_str(),
            "blocked main navigation error reply",
            |event| event["id"] == json!(41_006) && event["result"]["errorText"].is_string(),
        )
        .await;
        let reply = ctx
            .sent
            .iter()
            .find(|event| event["id"] == json!(41_006))
            .expect("navigate reply");
        assert!(reply["error"].is_null(), "{reply:?}");
        assert_eq!(reply["result"]["errorText"], "net::ERR_BLOCKED_BY_CLIENT");
    }
    if error_document {
        let evaluate = evaluate_until_value_async(
            &mut ctx,
            &session,
            41_008,
            "location.href",
            &json!(NETWORK_ERROR_PAGE_URL),
            "error document replaces the blocked navigation",
        )
        .await;
        assert!(evaluate["error"].is_null(), "{evaluate:?}");
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn main_navigation_uses_shared_redirect_interception() {
    for fail in [true, false] {
        navigation_redirect_contract(NavigationEntry::Main, fail).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn iframe_navigation_uses_shared_redirect_interception() {
    for fail in [true, false] {
        navigation_redirect_contract(NavigationEntry::Frame, fail).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn popup_navigation_uses_shared_redirect_interception() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for fail in [true, false] {
                navigation_redirect_contract(NavigationEntry::Popup, fail).await;
            }
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unmatched_navigation_redirects_publish_each_request_before_its_response() {
    tokio::task::LocalSet::new()
        .run_until(unmatched_navigation_redirect_contract())
        .await;
}

async fn unmatched_navigation_redirect_contract() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let middle_response = Arc::new(tokio::sync::Notify::new());
    let gate = middle_response.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let destination_hits = hits.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/page", get(|| async {
                    ([(CONTENT_TYPE.as_str(), "text/html")],
                     "<!doctype html><form method=post action=/start><input name=payload value=original></form>")
                }))
                .route("/start", any(|method: Method, body: bytes::Bytes| async move {
                    assert_eq!(method, Method::POST);
                    assert_eq!(body.as_ref(), b"payload=original");
                    (StatusCode::TEMPORARY_REDIRECT, [("location", "/middle")])
                }))
                .route("/middle", any(move |method: Method, body: bytes::Bytes| {
                    let gate = gate.clone();
                    async move {
                        assert_eq!(method, Method::POST);
                        assert_eq!(body.as_ref(), b"payload=original");
                        gate.notified().await;
                        (StatusCode::FOUND, [("location", "/blocked")])
                    }
                }))
                .route("/blocked", get(move || {
                    let hits = destination_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        ([(CONTENT_TYPE.as_str(), "text/html")], "<!doctype html><body>done</body>")
                    }
                })),
        ).await.unwrap();
    });
    let mut ctx = TestContext::new();
    ctx.enable_background_navigation_scheduler_for_test();
    with_loaded_http_document(&mut ctx, &format!("http://{addr}/page"), "SID-1", "TID-1").await;
    enable_runtime_async(&mut ctx, "SID-1", 43_000).await;
    ctx.process_async(
        json!({"id":43_001,"method":"Fetch.enable","sessionId":"SID-1",
        "params":{"patterns":[{"urlPattern":"*/blocked","resourceType":"Document"}]}}),
    )
    .await;
    ctx.expect_result(43_001, json!({}), Some("SID-1"));
    ctx.sent.clear();
    ctx.process_async(
        json!({"id":43_002,"method":"Runtime.evaluate","sessionId":"SID-1",
        "params":{"expression":"document.querySelector('form').submit()"}}),
    )
    .await;
    let middle_url = format!("http://{addr}/middle");
    wait_until_scheduler_message(
        &mut ctx,
        "unmatched redirect request before held response",
        |event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["request"]["url"] == middle_url
        },
    )
    .await;
    let middle = ctx
        .sent
        .iter()
        .find(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["request"]["url"] == middle_url
        })
        .unwrap();
    let network_id = middle["params"]["requestId"].clone();
    assert_eq!(middle["params"]["request"]["method"], "POST");
    assert_eq!(middle["params"]["request"]["postData"], "payload=original");
    assert_eq!(
        middle["params"]["request"]["headers"]["Content-Type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(middle["params"]["redirectResponse"]["status"], 307);
    middle_response.notify_one();
    let blocked_url = format!("http://{addr}/blocked");
    let paused = wait_for_request_paused(
        &mut ctx,
        &blocked_url,
        "matched redirect after method rewrite",
    )
    .await;
    assert_eq!(paused["params"]["networkId"], network_id);
    assert_eq!(paused["params"]["request"]["method"], "GET");
    assert!(paused["params"]["request"].get("postData").is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let requests = ctx
        .sent
        .iter()
        .filter(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["requestId"] == network_id
        })
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 3, "one event per hop: {requests:?}");
    assert_eq!(requests[0]["params"]["request"]["method"], "POST");
    assert_eq!(requests[1]["params"]["request"]["url"], middle_url);
    assert_eq!(requests[2]["params"]["request"]["method"], "GET");
    assert_eq!(requests[2]["params"]["request"]["url"], blocked_url);
    assert_eq!(requests[2]["params"]["redirectResponse"]["status"], 302);
    assert!(requests[2]["params"]["request"].get("postData").is_none());
    ctx.process_async(
        json!({"id":43_003,"method":"Fetch.continueRequest","sessionId":"SID-1",
        "params":{"requestId":paused["params"]["requestId"]}}),
    )
    .await;
    ctx.expect_result(43_003, json!({}), Some("SID-1"));
    wait_until_message(&mut ctx, "SID-1", "redirect chain completion", |event| {
        event["method"] == "Network.loadingFinished" && event["params"]["requestId"] == network_id
    })
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        ctx.sent
            .iter()
            .filter(|event| event["method"] == "Network.requestWillBeSent"
                && event["params"]["requestId"] == network_id)
            .count(),
        3
    );
    server.abort();
}

async fn service_worker_navigation_redirect(
    in_iframe: bool,
    opaque: bool,
    replacement_body: Option<&str>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (observed, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let response = if opaque {
        "fetch(event.request).then(response => { if (response.type !== 'opaqueredirect') throw Error(response.type); return response; })"
    } else {
        "Response.redirect('/outside/target', 302)"
    };
    let worker = format!(
        r#"
self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(clients.claim()));
self.addEventListener('fetch', event => {{
    if (new URL(event.request.url).pathname === '/sw/source') {{
        event.respondWith({response});
    }}
}});
"#
    );
    let router = Router::new()
        .route(
            "/sw/page",
            get(|| async { axum::response::Html("<!doctype html><iframe></iframe>") }),
        )
        .route(
            "/sw/worker.js",
            get(move || async move { ([("content-type", "text/javascript")], worker) }),
        )
        .route(
            "/sw/source",
            get(|| async {
                (
                    axum::http::StatusCode::FOUND,
                    [("location", "/outside/target")],
                )
            }),
        )
        .route(
            "/outside/target",
            any(move |method: Method, body: bytes::Bytes| async move {
                observed.send((method, body)).unwrap();
                axum::response::Html("<!doctype html><body>redirect target</body>")
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut ctx = TestContext::new();
    with_loaded_http_document(
        &mut ctx,
        &format!("http://{addr}/sw/page"),
        "SID-1",
        "TID-1",
    )
    .await;
    enable_runtime_async(&mut ctx, "SID-1", 40_710).await;
    let registered = command(
        &mut ctx,
        40_711,
        "Runtime.evaluate",
        json!({
            "expression": "(async () => { await navigator.serviceWorker.register('/sw/worker.js'); await navigator.serviceWorker.ready; return true; })()",
            "awaitPromise": true, "returnByValue": true,
        }),
    )
    .await;
    assert_eq!(registered["result"]["result"]["value"], true);

    let target = format!("http://{addr}/outside/target");
    if replacement_body.is_some() {
        session_command(
            &mut ctx,
            "SID-1",
            40_712,
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": target, "resourceType": "Document", "requestStage": "Request"}]}),
        )
        .await;
    }
    let start_navigation = if in_iframe {
        json!({
            "id": 40_713, "sessionId": "SID-1", "method": "Runtime.evaluate",
            "params": {"expression": "document.querySelector('iframe').src='/sw/source'"},
        })
    } else {
        json!({
            "id": 40_713, "sessionId": "SID-1", "method": "Page.navigate",
            "params": {"url": format!("http://{addr}/sw/source")},
        })
    };
    ctx.process_async(start_navigation).await;

    let (expected_method, expected_body) = if let Some(replacement_body) = replacement_body {
        let paused = wait_for_request_paused_on_session(
            &mut ctx,
            "SID-1",
            &target,
            Some("Document"),
            "service worker redirect target pause",
        )
        .await;
        assert!(paused["params"]["responseStatusCode"].is_null());
        assert!(requests.try_recv().is_err(), "destination is still paused");
        session_command(
            &mut ctx,
            "SID-1",
            40_714,
            "Fetch.continueRequest",
            json!({
                "requestId": paused["params"]["requestId"],
                "method": "POST", "postData": STANDARD.encode(replacement_body),
            }),
        )
        .await;

        let network_id = paused["params"]["networkId"].as_str().unwrap();
        wait_for_network_loading_finished(
            &mut ctx,
            "SID-1",
            network_id,
            "redirect target terminal",
        )
        .await;
        (Method::POST, replacement_body.as_bytes())
    } else {
        wait_until_message(&mut ctx, "SID-1", "redirect target commits", |event| {
            event["method"] == "Page.frameNavigated" && event["params"]["frame"]["url"] == target
        })
        .await;
        (Method::GET, &[][..])
    };
    let (method, body) = requests
        .try_recv()
        .expect("redirect target request on the wire");
    assert_eq!(method, expected_method);
    assert_eq!(body.as_ref(), expected_body);
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn main_document_service_worker_redirect_accepts_method_and_body_edits() {
    for opaque in [false, true] {
        service_worker_navigation_redirect(false, opaque, Some("edit")).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn child_document_service_worker_redirect_accepts_method_and_body_edits() {
    for opaque in [false, true] {
        service_worker_navigation_redirect(true, opaque, Some("edit")).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn child_document_service_worker_redirect_follows_without_fetch_interception() {
    service_worker_navigation_redirect(true, true, None).await;
}

async fn service_worker_navigation_contract(stage: Option<&str>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route(
                    "/page",
                    get(|| async {
                        (
                            [(CONTENT_TYPE.as_str(), "text/html")],
                            "<!doctype html><body>register worker</body>",
                        )
                    }),
                )
                .route(
                    "/worker.js",
                    get(|| async {
                        (
                            [(CONTENT_TYPE.as_str(), "text/javascript")],
                            r#"
self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(clients.claim()));
self.addEventListener('fetch', event => {
  if (new URL(event.request.url).pathname === '/controlled') {
    event.respondWith(new Response('<!doctype html><body>service worker navigation</body>', {
      headers: {'Content-Type': 'text/html'}
    }));
  }
});
"#,
                        )
                    }),
                )
                .route(
                    "/controlled",
                    get(|| async {
                        (
                            [(CONTENT_TYPE.as_str(), "text/html")],
                            "<!doctype html><body>network navigation</body>",
                        )
                    }),
                ),
        )
        .await
        .unwrap();
    });
    let mut ctx = TestContext::new();
    with_loaded_http_document(&mut ctx, &format!("http://{addr}/page"), "SID-1", "TID-1").await;
    enable_runtime_async(&mut ctx, "SID-1", 42_000).await;
    ctx.process_async(json!({"id":42_001,"sessionId":"SID-1","method":"Runtime.evaluate",
        "params":{"expression":"(async () => { await navigator.serviceWorker.register('/worker.js'); await navigator.serviceWorker.ready; return true; })()", "awaitPromise":true,"returnByValue":true}})).await;
    crate::testing::wait_until_scheduler_message(
        &mut ctx,
        "service worker registration",
        |event| event["id"] == 42_001,
    )
    .await;
    let registered = take_response_by_id(&mut ctx, 42_001);
    assert_eq!(registered["result"]["result"]["value"], true);
    let pattern = match stage {
        Some(stage) => {
            json!({"urlPattern":"*/controlled","resourceType":"Document","requestStage":stage})
        }
        None => json!({"urlPattern":"*/never-matches","resourceType":"Document"}),
    };
    ctx.process_async(json!({"id":42_002,"sessionId":"SID-1","method":"Fetch.enable","params":{"patterns":[pattern]}})).await;
    ctx.expect_result(42_002, json!({}), Some("SID-1"));
    ctx.sent.clear();
    ctx.process_async(
        json!({"id":42_003,"sessionId":"SID-1","method":"Page.navigate",
        "params":{"url":format!("http://{addr}/controlled")}}),
    )
    .await;
    if let Some(stage) = stage {
        crate::testing::wait_until_scheduler_message(
            &mut ctx,
            "controlled navigation pause",
            |event| event["method"] == "Fetch.requestPaused" && event["sessionId"] == "SID-1",
        )
        .await;
        let pause = ctx.take_first_matching("controlled navigation pause", |event| {
            event["method"] == "Fetch.requestPaused"
        });
        if stage == "Response" {
            ctx.process_async(json!({"id":42_005,"sessionId":"SID-1","method":"Fetch.getResponseBody","params":{"requestId":pause["params"]["requestId"]}})).await;
            crate::testing::wait_until_scheduler_message(
                &mut ctx,
                "captured controlled response body",
                |event| event["id"] == 42_005,
            )
            .await;
            let body = take_response_by_id(&mut ctx, 42_005);
            assert!(body.get("result").is_some(), "{body:?}");
        }
        ctx.process_async(json!({"id":42_006,"sessionId":"SID-1","method":if stage == "Response" {"Fetch.continueResponse"} else {"Fetch.continueRequest"},"params":{"requestId":pause["params"]["requestId"]}})).await;
        ctx.expect_result(42_006, json!({}), Some("SID-1"));
    }
    crate::testing::wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    ctx.process_async(
        json!({"id":42_004,"sessionId":"SID-1","method":"Runtime.evaluate",
        "params":{"expression":"[document.body.textContent, navigator.serviceWorker.controller !== null]","returnByValue":true}}),
    )
    .await;
    let result = take_response_by_id(&mut ctx, 42_004);
    assert_eq!(
        result["result"]["result"]["value"],
        json!(["service worker navigation", true])
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn unmatched_navigation_interception_preserves_service_worker_response() {
    service_worker_navigation_contract(None).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn request_interception_preserves_service_worker_navigation() {
    service_worker_navigation_contract(Some("Request")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn response_interception_preserves_service_worker_client_after_body_capture() {
    service_worker_navigation_contract(Some("Response")).await;
}
