use super::*;

#[tokio::test]
async fn no_content_navigation_retains_document_and_reports_abort() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for background in [false, true] {
                for (status, mime) in [
                    (204, "text/plain"),
                    (205, "text/plain"),
                    (204, "application/pdf"),
                    (205, "image/png"),
                ] {
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let address = listener.local_addr().unwrap();
                    let server = tokio::spawn(async move {
                        axum::serve(
                            listener,
                            axum::Router::new().route(
                                "/empty",
                                axum::routing::get(move || async move {
                                    (
                                        axum::http::StatusCode::from_u16(status).unwrap(),
                                        [("content-type", mime)],
                                        "",
                                    )
                                }),
                            ),
                        )
                        .await
                        .unwrap();
                    });
                    let mut ctx = TestContext::new();
                    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
                    ensure_initial_document_for_session(&mut ctx, Some("SID-1")).await;
                    for (id, method, params) in [
                        (1, "Page.enable", json!({})),
                        (2, "Network.enable", json!({})),
                        (3, "Runtime.enable", json!({})),
                        (4, "Page.setLifecycleEventsEnabled", json!({"enabled":true})),
                        (5, "Runtime.evaluate", json!({"expression":
                            "globalThis.retainedMarker=42;document.body.innerHTML='<input id=field value=retained>'"})),
                        (6, "Page.getNavigationHistory", json!({})),
                    ] {
                        ctx.process_async(json!({"id":id,"method":method,"params":params,"sessionId":"SID-1"})).await;
                        assert!(ctx.sent.iter().find(|message| message["id"] == id).unwrap()["error"].is_null());
                    }
                    let history = take_response_by_id(&mut ctx, 6)["result"].clone();
                    ctx.sent.clear();
                    if background {
                        ctx.enable_background_navigation_scheduler_for_test();
                    }
                    let url = format!("http://{address}/empty");
                    ctx.process_and_wait_for_response_async(json!({
                        "id":7,"method":"Page.navigate","sessionId":"SID-1","params":{"url":url}
                    })).await;
                    let reply = take_response_by_id(&mut ctx, 7);
                    assert!(reply["error"].is_null(), "{reply}");
                    assert_eq!(reply["result"]["errorText"], "net::ERR_ABORTED");
                    assert_eq!(reply["result"]["isDownload"], false);
                    let loader_id = &reply["result"]["loaderId"];
                    assert!(loader_id.is_string());
                    wait_until_scheduler_message(&mut ctx, "no-content terminal", |message| {
                        message["method"] == "Network.loadingFailed"
                            && message["params"]["requestId"] == *loader_id
                    }).await;
                    let response = ctx.sent.iter().find(|message| {
                        message["method"] == "Network.responseReceived"
                            && message["params"]["requestId"] == *loader_id
                    }).unwrap();
                    assert_eq!(response["params"]["response"]["status"], status);
                    assert_eq!(response["params"]["response"]["url"], url);
                    let terminals: Vec<_> = ctx.sent.iter().filter(|message| {
                        matches!(message["method"].as_str(), Some("Network.loadingFailed" | "Network.loadingFinished"))
                            && message["params"]["requestId"] == *loader_id
                    }).collect();
                    assert_eq!(terminals.len(), 1);
                    assert_eq!(terminals[0]["params"]["errorText"], "net::ERR_ABORTED");
                    assert_eq!(terminals[0]["params"]["canceled"], true);
                    assert!(!ctx.sent.iter().any(|message| {
                        matches!(message["method"].as_str(), Some("Page.frameNavigated" | "Runtime.executionContextsCleared"))
                            || message["method"] == "Page.lifecycleEvent"
                                && message["params"]["loaderId"] == *loader_id
                                && message["params"]["name"] == "DOMContentLoaded"
                    }));
                    ctx.process_async(json!({"id":8,"method":"Runtime.evaluate","sessionId":"SID-1",
                        "params":{"expression":"[location.href,retainedMarker,document.querySelector('#field').value]","returnByValue":true}})).await;
                    assert_eq!(take_response_by_id(&mut ctx, 8)["result"]["result"]["value"], json!(["about:blank",42,"retained"]));
                    ctx.process_async(json!({"id":9,"method":"Page.getNavigationHistory","sessionId":"SID-1"})).await;
                    assert_eq!(take_response_by_id(&mut ctx, 9)["result"], history);
                    ctx.process_and_wait_for_response_async(json!({"id":10,"method":"Page.navigate","sessionId":"SID-1",
                        "params":{"url":"data:text/html,<body>next document"}})).await;
                    assert!(take_response_by_id(&mut ctx, 10)["result"]["errorText"].is_null());
                    server.abort();
                }
            }
        }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn data_url_commit_applies_preloads_worlds_and_bindings_before_author_script() {
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ensure_initial_document_for_session(&mut ctx, Some("SID-1")).await;

    ctx.process_async(json!({
        "id": 90_100,
        "method": "Runtime.enable",
        "sessionId": "SID-1"
    }))
    .await;
    take_response_by_id(&mut ctx, 90_100);

    ctx.process_async(json!({
        "id": 90_101,
        "method": "Page.addScriptToEvaluateOnNewDocument",
        "sessionId": "SID-1",
        "params": { "source": "globalThis.__dataPreload = 'ready';" }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 90_101)["result"]["identifier"],
        json!("1")
    );

    ctx.process_async(json!({
        "id": 90_102,
        "method": "Page.addScriptToEvaluateOnNewDocument",
        "sessionId": "SID-1",
        "params": {
            "source": "globalThis.__dataNamed = 'ready'; dataBinding('named-preload');",
            "worldName": "data-world"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 90_102)["result"]["identifier"],
        json!("2")
    );

    ctx.process_async(json!({
        "id": 90_103,
        "method": "Runtime.addBinding",
        "sessionId": "SID-1",
        "params": { "name": "dataBinding" }
    }))
    .await;
    take_response_by_id(&mut ctx, 90_103);
    ctx.sent.clear();

    let url = concat!(
        "data:text/html,<!doctype html><script>",
        "globalThis.__dataCommitOrdering=JSON.stringify([globalThis.__dataPreload,typeof dataBinding]);",
        "dataBinding('author-script');",
        "</script>"
    );
    ctx.process_async(json!({
        "id": 90_104,
        "method": "Page.navigate",
        "sessionId": "SID-1",
        "params": { "url": url }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 90_104)["result"]["frameId"],
        json!("TID-1")
    );

    ctx.process_async(json!({
        "id": 90_105,
        "method": "Runtime.evaluate",
        "sessionId": "SID-1",
        "params": {
            "expression": "globalThis.__dataCommitOrdering",
            "returnByValue": true
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 90_105)["result"]["result"]["value"],
        json!(r#"["ready","function"]"#)
    );

    let named_context_id = ctx
        .sent
        .iter()
        .find(|message| {
            message["method"] == json!("Runtime.executionContextCreated")
                && message["params"]["context"]["name"] == json!("data-world")
        })
        .and_then(|message| message["params"]["context"]["id"].as_i64())
        .expect("data URL commit should publish the named-world execution context");
    ctx.process_async(json!({
        "id": 90_106,
        "method": "Runtime.evaluate",
        "sessionId": "SID-1",
        "params": {
            "contextId": named_context_id,
            "expression": "globalThis.__dataNamed",
            "returnByValue": true
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 90_106)["result"]["result"]["value"],
        json!("ready")
    );

    let binding_payloads = ctx
        .sent
        .iter()
        .filter(|message| {
            message["method"] == json!("Runtime.bindingCalled")
                && message["params"]["name"] == json!("dataBinding")
        })
        .map(|message| message["params"]["payload"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        binding_payloads,
        vec![json!("named-preload"), json!("author-script")],
        "data URL named-world preload must run before its first author script"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_navigation_publishes_one_fact_and_separate_cdp_projection() {
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-typed",
        "TID-typed",
        "SID-typed",
        "about:blank",
    );
    ctx.enable_page_events_for_test(Some("SID-typed"));
    let mut events = Vec::new();

    let owner = crate::conn::CommandOwnerScope::for_session("SID-typed");
    let prepared = ctx.with_fixture(|conn| {
        crate::domains::page::prepare_renderer_navigation_request(
            conn,
            owner.clone(),
            "data:text/html,<body>typed</body>",
            "GET",
            None,
            &[],
            moli_fetch::BrowserNavigationRequestKind::Navigate,
            None,
            None,
            None,
            None,
            None,
        )
    });
    let mut command = crate::conn::CommandDispatchContext::default();
    ctx.run_fixture_projection(&mut command, move |driver, context| {
        Box::pin(prepared.run(driver, context))
    })
    .await
    .unwrap();
    let (before, boundary, after) = command.take_renderer_fenced_protocol_events();
    events.extend(before.iter().chain(&after).cloned());
    let output = crate::conn::CdpTurnOutcome::new_with_protocol_events(
        before,
        ctx.with_fixture(|conn| conn.take_scheduler_events()),
    )
    .with_renderer_output_boundary(boundary, after)
    .with_renderer_output_predecessor(command.take_renderer_output_predecessor());
    let (messages, scheduler) = ctx.route_completed_command_outcome_for_test(output).await;
    ctx.sent.extend(messages);
    ctx.route_direct_command_output_for_test(Vec::new(), scheduler)
        .await;

    let parts = events
        .into_iter()
        .map(|event| event.into_parts())
        .collect::<Vec<_>>();
    assert!(
        parts.iter().all(|(message, _)| message.get("id").is_none()),
        "renderer-owned navigation must not synthesize a command response"
    );
    let frame_methods = parts
        .iter()
        .filter_map(|(message, _)| {
            message["method"]
                .as_str()
                .filter(|method| method.starts_with("Page.frame"))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        &frame_methods[..5],
        &[
            "Page.frameScheduledNavigation",
            "Page.frameRequestedNavigation",
            "Page.frameClearedScheduledNavigation",
            "Page.frameStartedNavigating",
            "Page.frameStartedLoading",
        ],
        "renderer navigation probes must precede browser-side load start: {frame_methods:?}"
    );
    let (message, wire_fact) = parts
        .iter()
        .find(|(message, _)| message["method"] == json!("Page.frameStartedNavigating"))
        .expect("renderer navigation should emit frameStartedNavigating");

    assert_eq!(message["sessionId"], "SID-typed");
    assert_eq!(message["params"]["frameId"], "TID-typed");
    assert_eq!(message["params"]["loaderId"], LOADER_ID);
    assert_eq!(
        message["params"]["url"],
        "data:text/html,<body>typed</body>"
    );
    assert!(
        wire_fact.is_none(),
        "CDP wire events must not publish the same fact twice"
    );
    let facts = parts.iter().filter_map(|(_, fact)| fact.as_ref()).filter(|fact| matches!(
        fact, AutomationEvent::NavigationFrame(event) if event.kind == NavigationFrameEventKind::StartedNavigating
    )).collect::<Vec<_>>();
    assert_eq!(
        facts.len(),
        1,
        "the source Page publishes one navigation-start fact"
    );
    assert!(matches!(
        facts[0],
        AutomationEvent::NavigationFrame(event)
            if event.kind == NavigationFrameEventKind::StartedNavigating
                && event.frame_id.as_str() == "TID-typed"
                && event.loader_id.as_ref().map(|id| id.as_str()) == Some(LOADER_ID)
                && event.url == "data:text/html,<body>typed</body>"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_targets_background_owner_without_activation() {
    let mut ctx = TestContext::new();
    let mut bc = BrowserContext::new("BID-1".to_owned());
    bc.set_active_target_id("TID-active".to_owned());
    bc.attach_active_session("SID-active".to_owned());
    bc.set_committed_url_for_test("data:text/html,<body>active</body>".to_owned());
    bc.insert_page_target_host(PageTargetHost::with_url(
        "TID-background".to_owned(),
        Some("SID-background".to_owned()),
        "about:blank".to_owned(),
    ));
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

    let background_url = "data:text/html,<title>Background</title><main>background</main>";
    ctx.process_async(json!({
        "id": 1204,
        "method": "Page.navigate",
        "sessionId": "SID-background",
        "params": { "url": background_url }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 1204);
    assert_eq!(response["sessionId"], json!("SID-background"));
    assert_eq!(response["result"]["frameId"], json!("TID-background"));

    ctx.with_fixture(|conn| {
        let background = {
            let browser_context = conn.browser_context.as_ref().unwrap();
            assert_eq!(
                browser_context.active_target_id(),
                Some("TID-active"),
                "background Page.navigate should not activate the target"
            );
            assert_eq!(
                browser_context.visible_url(),
                "data:text/html,<body>active</body>",
                "background Page.navigate should not rewrite the active target identity"
            );

            browser_context
                .background_target("TID-background")
                .expect("background target should remain background")
        };
        assert!(background.has_loaded_page());
        assert_eq!(background.visible_url(), background_url);
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_targets_inactive_owner_without_activation() {
    let mut ctx = TestContext::new();
    let mut inactive = BrowserContext::new("BID-inactive".to_owned());
    inactive.set_active_target_id("TID-inactive".to_owned());
    inactive.attach_active_session("SID-inactive".to_owned());
    inactive.set_committed_url_for_test("about:blank".to_owned());
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(inactive));

    let inactive_url = "data:text/html,<title>Inactive</title><main>inactive</main>";
    ctx.process_async(json!({
        "id": 1205,
        "method": "Page.navigate",
        "sessionId": "SID-inactive",
        "params": { "url": inactive_url }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 1205);
    assert_eq!(response["sessionId"], json!("SID-inactive"));
    assert_eq!(response["result"]["frameId"], json!("TID-inactive"));
    ctx.with_fixture(|conn| {
        assert!(
            conn.browser_context.is_none(),
            "inactive Page.navigate should not activate its browser context"
        )
    });
    ctx.with_fixture(|conn| {
        let inactive = {
            conn.inactive_browser_contexts
                .iter()
                .find(|browser_context| browser_context.id == "BID-inactive")
                .expect("inactive browser context should stay background")
        };
        assert!(inactive.has_loaded_page());
        assert_eq!(inactive.visible_url(), inactive_url);
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn svg_navigation_commits_an_xml_document() {
    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg"><title>figure</title></svg>"#;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = axum::Router::new().route(
            "/figure",
            axum::routing::get(|| async {
                ([("content-type", "Image/SVG+XML; charset=utf-8")], SVG)
            }),
        );
        axum::serve(listener, app).await.unwrap();
    });

    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ensure_initial_document_for_session(&mut ctx, Some("SID-1")).await;
    ctx.enable_page_events_for_test(Some("SID-1"));
    for url in [
        format!("http://{addr}/figure"),
        format!("data:image/svg+xml;base64,{}", BASE64_STANDARD.encode(SVG)),
    ] {
        ctx.process_and_wait_for_response_async(json!({
            "id": 1, "method": "Page.navigate", "sessionId": "SID-1", "params": {"url": url}
        }))
        .await;
        let reply = take_response_by_id(&mut ctx, 1);
        assert!(reply["result"]["loaderId"].is_string(), "{url}: {reply}");
        assert!(reply["result"]["errorText"].is_null(), "{url}: {reply}");
        assert_ne!(reply["result"]["isDownload"], true, "{url}: {reply}");
        let is_commit = |event: &serde_json::Value| {
            event["method"] == "Page.frameNavigated"
                && event["params"]["frame"]["loaderId"] == reply["result"]["loaderId"]
        };
        wait_until_message(&mut ctx, "SID-1", "SVG frame commit", is_commit).await;
        let commit = ctx.take_first_matching("SVG frame commit", is_commit);
        assert_eq!(commit["params"]["frame"]["mimeType"], "image/svg+xml");
        ctx.process_async(json!({
            "id": 2, "method": "Runtime.evaluate", "sessionId": "SID-1",
            "params": {
                "expression": "[location.href, document.contentType, document.documentElement.localName, document.documentElement.namespaceURI]",
                "returnByValue": true
            }
        })).await;
        assert_eq!(
            take_response_by_id(&mut ctx, 2)["result"]["result"]["value"],
            json!([url, "image/svg+xml", "svg", "http://www.w3.org/2000/svg"])
        );
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn http_error_downloads_fail_without_saving_the_error_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/missing",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::NOT_FOUND,
                        [("content-type", "application/octet-stream")],
                        "missing",
                    )
                }),
            )
            .route(
                "/failed",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        [("content-disposition", "attachment")],
                        "failed",
                    )
                }),
            )
            .route(
                "/page",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::NOT_FOUND,
                        axum::response::Html("<title>still a document</title>"),
                    )
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ensure_initial_document_for_session(&mut ctx, Some("SID-1")).await;
    let root = ctx.allow_downloads(1).await;
    for (id, path) in [(2, "missing"), (3, "failed"), (4, "page")] {
        ctx.process_and_wait_for_response_async(json!({
            "id":id, "method":"Page.navigate", "sessionId":"SID-1",
            "params":{"url":format!("http://{addr}/{path}")}
        }))
        .await;
        let reply = take_response_by_id(&mut ctx, id);
        assert!(reply["error"].is_null(), "{reply}");
        if path == "page" {
            assert!(reply["result"]["errorText"].is_null(), "{reply}");
        } else {
            assert_eq!(
                reply["result"]["errorText"], "net::ERR_INVALID_RESPONSE",
                "{reply}"
            );
            assert_eq!(reply["result"]["isDownload"], true);
        }
    }
    assert!(
        !ctx.sent
            .iter()
            .any(|m| m["method"] == "Browser.downloadWillBegin")
    );
    assert!(root.path().read_dir().unwrap().next().is_none());
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn download_navigation_keeps_the_current_document() {
    const PAYLOAD: &str = "<title>binary payload</title>";
    let downloads = [
        (
            "/file",
            200,
            "application/octet-stream",
            false,
            Some(PAYLOAD),
        ),
        ("/pdf", 200, "application/pdf", false, Some(PAYLOAD)),
        ("/xml-image", 200, "image/other+xml", false, Some(PAYLOAD)),
        ("/svg", 200, "image/svg+xml", true, Some(PAYLOAD)),
        ("/zero", 200, "text/plain", true, Some("")),
        ("/empty", 204, "text/plain", true, None),
        ("/reset", 205, "text/plain", true, None),
        ("/empty-bin", 204, "application/octet-stream", false, None),
        ("/reset-bin", 205, "application/octet-stream", false, None),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut app = axum::Router::new();
        for (path, status, mime, attachment, body) in downloads {
            app = app.route(
                path,
                axum::routing::get(move || async move {
                    let mut response = axum::response::Response::builder()
                        .status(status)
                        .header("content-type", mime)
                        .header("x-content-type-options", "nosniff");
                    if attachment {
                        response = response.header("content-disposition", "attachment");
                    }
                    response
                        .body(axum::body::Body::from(body.unwrap_or_default()))
                        .unwrap()
                }),
            );
        }
        axum::serve(listener, app).await.unwrap();
    });

    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ensure_initial_document_for_session(&mut ctx, Some("SID-1")).await;
    let root = ctx.allow_downloads(1).await;
    for (id, (path, .., expected)) in (2..).zip(downloads) {
        ctx.process_and_wait_for_response_async(json!({
            "id": id, "method": "Page.navigate", "sessionId": "SID-1",
            "params": {"url": format!("http://{addr}{path}")}
        }))
        .await;
        let reply = take_response_by_id(&mut ctx, id);
        assert_eq!(reply["result"]["isDownload"], true, "{path}: {reply}");
        assert_eq!(
            reply["result"]["errorText"], "net::ERR_ABORTED",
            "{path}: {reply}"
        );
        ctx.assert_download(&root, &path[1..], expected.map(str::as_bytes))
            .await;
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context.as_ref().unwrap().visible_url(),
                "about:blank"
            );
        });
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_with_post_parse_location_download_keeps_loaded_document_and_emits_download() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/page");
    let server = tokio::spawn(async move {
        let app = axum::Router::new()
            .route(
                "/page",
                axum::routing::get(|| async move {
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
                        "<!doctype html><html><body><main id=\"source\">source</main><script>setTimeout(() => location.assign('/download'), 0);</script></body></html>",
                    )
                }),
            )
            .route(
                "/download",
                axum::routing::get(|| async move {
                    (
                        [
                            (axum::http::header::CONTENT_TYPE.as_str(), "text/plain"),
                            (
                                axum::http::header::CONTENT_DISPOSITION.as_str(),
                                "attachment; filename=\"saved.txt\"",
                            ),
                        ],
                        "download-body",
                    )
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });

    let download_root = std::env::temp_dir().join(format!(
        "moli-cdp-post-parse-download-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-POST-PARSE-DOWNLOAD",
        "TID-POST-PARSE-DOWNLOAD",
        "SID-POST-PARSE-DOWNLOAD",
        "about:blank",
    );

    ctx.process_async(json!({
        "id": 200,
        "method": "Browser.setDownloadBehavior",
        "params": {
            "behavior": "allowAndName",
            "downloadPath": download_root.to_string_lossy(),
            "eventsEnabled": true
        }
    }))
    .await;
    ctx.expect_result(200, json!({}), None);

    ctx.navigate_with_page_events(json!({
        "id": 201,
        "method": "Page.navigate",
        "sessionId": "SID-POST-PARSE-DOWNLOAD",
        "params": { "url": url }
    }))
    .await;

    consume_main_document_navigation_start(&mut ctx);
    let navigation = take_response_by_id(&mut ctx, 201);
    assert_eq!(
        navigation["result"]["frameId"],
        json!("TID-POST-PARSE-DOWNLOAD")
    );
    assert!(
        navigation["result"].get("isDownload").is_none(),
        "post-parse location download should keep the source document navigation result loaded: {navigation:?}"
    );
    assert!(
        navigation["result"].get("loaderId").is_some(),
        "loaded navigation should still expose loaderId: {navigation:?}"
    );

    wait_until_message(
        &mut ctx,
        None,
        "post-parse location download will begin",
        |message| message["method"] == json!("Browser.downloadWillBegin"),
    )
    .await;
    wait_until_message(
        &mut ctx,
        None,
        "post-parse location download completion",
        |message| {
            message["method"] == json!("Browser.downloadProgress")
                && message["params"]["state"] == json!("completed")
        },
    )
    .await;

    let sent = ctx.take_all();
    let will_begin = sent
        .iter()
        .find(|message| message["method"] == json!("Browser.downloadWillBegin"))
        .expect("post-parse location download should emit Browser.downloadWillBegin");
    assert_eq!(
        will_begin["params"]["suggestedFilename"],
        json!("saved.txt")
    );
    let completed = sent
        .iter()
        .find(|message| {
            message["method"] == json!("Browser.downloadProgress")
                && message["params"]["state"] == json!("completed")
        })
        .expect("post-parse location download should emit completed progress");
    let guid = completed["params"]["guid"]
        .as_str()
        .expect("completed download should include guid");
    let artifact_path = download_root.join(guid);
    let body = std::fs::read_to_string(&artifact_path).expect("download artifact should exist");
    assert_eq!(body, "download-body");

    ctx.process_async(json!({
        "id": 202,
        "method": "Runtime.evaluate",
        "sessionId": "SID-POST-PARSE-DOWNLOAD",
        "params": {
            "expression": "location.pathname + '|' + document.getElementById('source').id"
        }
    }))
    .await;
    let evaluate = take_response_by_id(&mut ctx, 202);
    assert_eq!(evaluate["result"]["result"]["value"], json!("/page|source"));

    let _ = std::fs::remove_dir_all(&download_root);
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn page_navigate_does_not_mask_later_renderer_requested_navigation() {
    async fn source() -> impl axum::response::IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            "<!doctype html><title>source</title>",
        )
    }

    async fn child() -> impl axum::response::IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            "<!doctype html><title>child</title>",
        )
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/source", axum::routing::get(source))
                .route("/child", axum::routing::get(child)),
        )
        .await
        .unwrap();
    });
    let source_url = format!("http://{addr}/source");
    let child_url = format!("http://{addr}/child");
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ctx.enable_page_events_for_test(Some("SID-1"));

    ctx.process_and_wait_for_response_async(json!({
        "id": 20_100,
        "method": "Page.navigate",
        "sessionId": "SID-1",
        "params": { "url": source_url }
    }))
    .await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let _ = take_response_by_id(&mut ctx, 20_100);
    assert!(
        !ctx.sent.iter().any(|message| matches!(
            message["method"].as_str(),
            Some("Page.frameScheduledNavigation" | "Page.frameRequestedNavigation")
        )),
        "browser-initiated Page.navigate must not emit renderer navigation probes: {:?}",
        ctx.sent
    );
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 20_101,
        "method": "Runtime.evaluate",
        "sessionId": "SID-1",
        "params": {
            "expression": "location.assign('/child'); 'ok'",
            "returnByValue": true
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 20_101);
    assert_eq!(response["result"]["result"]["value"], json!("ok"));
    wait_until_message(
        &mut ctx,
        Some("SID-1"),
        "renderer-requested child navigation",
        |message| message["method"] == json!("Page.frameRequestedNavigation"),
    )
    .await;
    let requested_index = ctx
        .sent
        .iter()
        .position(|message| message["method"] == json!("Page.frameRequestedNavigation"))
        .expect("renderer navigation should emit frameRequestedNavigation");
    assert_eq!(ctx.sent[requested_index]["params"]["url"], json!(child_url));
    let cleared_index = ctx
        .sent
        .iter()
        .position(|message| message["method"] == json!("Page.frameClearedScheduledNavigation"))
        .expect("renderer navigation should clear its scheduled probe before load start");
    let started_index = ctx
        .sent
        .iter()
        .position(|message| message["method"] == json!("Page.frameStartedNavigating"))
        .expect("renderer navigation should start loading");
    assert!(requested_index < cleared_index && cleared_index < started_index);

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_location_reload_keeps_browser_navigation_headers() {
    let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/page",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let request_tx = request_tx.clone();
                    async move {
                        request_tx.send(headers).unwrap();
                        (
                            [
                                (axum::http::header::CONTENT_TYPE.as_str(), "text/html"),
                                ("set-cookie", "sid=1; Path=/; SameSite=Lax"),
                            ],
                            "<!doctype html><title>reload headers</title>",
                        )
                    }
                }),
            ),
        )
        .await
        .unwrap();
    });

    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ctx.enable_page_events_for_test(Some("SID-1"));
    ctx.process_and_wait_for_response_async(json!({
        "id": 20_109,
        "method": "Network.enable",
        "sessionId": "SID-1"
    }))
    .await;
    let url = format!("http://{addr}/page");

    ctx.process_and_wait_for_response_async(json!({
        "id": 20_110,
        "method": "Page.navigate",
        "sessionId": "SID-1",
        "params": { "url": url }
    }))
    .await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let _ = request_rx.recv().await.expect("initial navigation request");
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 20_111,
        "method": "Runtime.evaluate",
        "sessionId": "SID-1",
        "params": {
            "expression": "location.reload(); 'reload requested'",
            "returnByValue": true
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 20_111)["result"]["result"]["value"],
        json!("reload requested")
    );
    // The evaluation reply can precede the scheduler turn that starts the load.
    let headers = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ctx.drive_owned_wait(request_rx.recv()),
    )
    .await
    .expect("renderer reload should reach the server")
    .expect("renderer reload request headers");
    let value = |name: &'static str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };

    assert_eq!(
        value(axum::http::header::ACCEPT.as_str()).as_deref(),
        Some(
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"
        )
    );
    assert_eq!(
        value(axum::http::header::ACCEPT_LANGUAGE.as_str()).as_deref(),
        Some("en-US,en;q=0.9")
    );
    assert_eq!(value("sec-fetch-mode").as_deref(), Some("navigate"));
    assert_eq!(value("sec-fetch-dest").as_deref(), Some("document"));
    assert_eq!(value("sec-fetch-site").as_deref(), Some("same-origin"));
    assert_eq!(value("referer").as_deref(), Some(url.as_str()));
    assert_eq!(value("cache-control").as_deref(), Some("max-age=0"));
    assert!(value("sec-ch-ua").is_some());
    assert!(value("sec-ch-ua-mobile").is_some());
    assert!(value("sec-ch-ua-platform").is_some());

    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let messages = ctx.take_all();
    let request = messages
        .iter()
        .find(|message| {
            message["method"] == json!("Network.requestWillBeSent")
                && message["params"]["request"]["url"] == json!(url)
        })
        .expect("reload should emit requestWillBeSent");
    let request_id = request["params"]["requestId"].clone();
    let extra_info = messages
        .iter()
        .find(|message| {
            message["method"] == json!("Network.requestWillBeSentExtraInfo")
                && message["params"]["requestId"] == request_id
        })
        .expect("reload should emit requestWillBeSentExtraInfo");
    assert_eq!(
        extra_info["params"]["headers"]["Cache-Control"],
        json!("max-age=0")
    );
    assert!(extra_info["params"]["headers"]["Accept"].is_string());
    assert_eq!(
        extra_info["params"]["headers"]["Sec-Fetch-Mode"],
        json!("navigate")
    );
    assert_eq!(extra_info["params"]["headers"]["Cookie"], json!("sid=1"));

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_top_level_form_post_preserves_request_through_document_commit() {
    let (request_tx, mut request_rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let submit_tx = request_tx.clone();
        let app = axum::Router::new()
            .route(
                "/source",
                axum::routing::get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
                        "<!doctype html><title>source</title><main>source</main>",
                    )
                }),
            )
            .route(
                "/submit",
                axum::routing::post(
                    move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                        let submit_tx = submit_tx.clone();
                        async move {
                            let content_type = headers
                                .get(axum::http::header::CONTENT_TYPE)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_owned);
                            let _ = submit_tx.send((content_type, body.to_vec()));
                            (
                                [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
                                "<!doctype html><title>posted</title><main id=posted>committed POST response</main>",
                            )
                        }
                    },
                ),
            );
        axum::serve(listener, app).await.unwrap();
    });

    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-POST", "TID-POST", "SID-POST", "about:blank");
    ctx.process_async(json!({
        "id": 20_200,
        "method": "Network.enable",
        "sessionId": "SID-POST"
    }))
    .await;
    take_response_by_id(&mut ctx, 20_200);
    ctx.process_and_wait_for_response_async(json!({
        "id": 20_201,
        "method": "Page.navigate",
        "sessionId": "SID-POST",
        "params": { "url": format!("http://{addr}/source") }
    }))
    .await;
    let initial_navigation = take_response_by_id(&mut ctx, 20_201);
    let initial_loader_id = initial_navigation["result"]["loaderId"]
        .as_str()
        .expect("initial navigation should return a loader id")
        .to_owned();
    wait_until_renderer_document_load(&mut ctx, Some("SID-POST"), "TID-POST", &initial_loader_id)
        .await;
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 20_202,
        "method": "Runtime.evaluate",
        "sessionId": "SID-POST",
        "params": {
            "expression": r#"
(() => {
  const form = document.createElement('form');
  form.method = 'post';
  form.action = '/submit?existing=1';
  const input = document.createElement('input');
  input.name = 'a b';
  input.value = 'c+d';
  form.appendChild(input);
  document.body.appendChild(form);
  form.submit();
  return 'submitted';
})()
"#,
            "returnByValue": true
        }
    }))
    .await;
    let evaluation = take_response_by_id(&mut ctx, 20_202);
    assert_eq!(evaluation["result"]["result"]["value"], json!("submitted"));

    let (content_type, request_body) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ctx.drive_owned_wait(request_rx.recv()),
    )
    .await
    .expect("top-level POST should reach the loopback server")
    .expect("top-level POST request channel should remain open");
    assert_eq!(
        content_type.as_deref(),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(request_body, b"a+b=c%2Bd");

    wait_until_message(
        &mut ctx,
        "SID-POST",
        "top-level POST Network request",
        |message| {
            message["method"] == json!("Network.requestWillBeSent")
                && message["params"]["request"]["url"]
                    == json!(format!("http://{addr}/submit?existing=1"))
        },
    )
    .await;
    let post_request = ctx
        .sent
        .iter()
        .find(|message| {
            message["method"] == json!("Network.requestWillBeSent")
                && message["params"]["request"]["url"]
                    == json!(format!("http://{addr}/submit?existing=1"))
        })
        .unwrap_or_else(|| {
            panic!(
                "POST navigation should publish a Network request: {:?}",
                ctx.sent
            )
        });
    let post_loader_id = post_request["params"]["loaderId"]
        .as_str()
        .expect("top-level POST request should have a loader id")
        .to_owned();
    assert_eq!(post_request["params"]["request"]["method"], json!("POST"));
    assert_eq!(
        post_request["params"]["request"]["postData"],
        json!("a+b=c%2Bd")
    );
    assert_eq!(
        post_request["params"]["request"]["headers"]["Content-Type"],
        json!("application/x-www-form-urlencoded")
    );
    wait_until_renderer_document_load(&mut ctx, Some("SID-POST"), "TID-POST", &post_loader_id)
        .await;
    assert!(
        loaded_page_html_for_test(&mut ctx)
            .await
            .contains("committed POST response"),
        "the POST response should replace the source Document"
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_after_target_discovery_emits_target_info_changed() {
    let mut ctx = TestContext::new_with_target_discovery(false);
    load_bc_with_session(
        &mut ctx,
        "BID-target-info-navigation",
        "TID-target-info-navigation",
        "SID-target-info-navigation",
        "about:blank",
    );

    ctx.process_async(json!({
        "id": 22,
        "method": "Target.setDiscoverTargets",
        "params": { "discover": true }
    }))
    .await;
    ctx.expect_result(22, json!({}), None);
    ctx.expect_event("Target.targetCreated", None);

    let url = "data:text/html,<title>Target Info Title</title><main>target info navigation</main>";
    ctx.process_async(json!({
        "id": 23,
        "method": "Page.navigate",
        "sessionId": "SID-target-info-navigation",
        "params": { "url": url }
    }))
    .await;

    wait_until_message(
        &mut ctx,
        None,
        "parsed document title targetInfoChanged",
        |message| {
            message["method"] == json!("Target.targetInfoChanged")
                && message["params"]["targetInfo"]["targetId"]
                    == json!("TID-target-info-navigation")
                && message["params"]["targetInfo"]["title"] == json!("Target Info Title")
        },
    )
    .await;
    let changed = ctx.take_first_matching("Target.targetInfoChanged", |message| {
        message["method"] == json!("Target.targetInfoChanged")
            && message["params"]["targetInfo"]["targetId"] == json!("TID-target-info-navigation")
            && message["params"]["targetInfo"]["title"] == json!("Target Info Title")
    });
    assert_eq!(
        changed["params"]["targetInfo"]["targetId"],
        json!("TID-target-info-navigation")
    );
    assert_eq!(changed["params"]["targetInfo"]["url"], json!(url));
    assert_eq!(
        changed["params"]["targetInfo"]["title"],
        json!("Target Info Title")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_unsafe_port_reports_the_network_failure() {
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ctx.enable_page_events_for_test(Some("SID-1"));
    ctx.process_async(json!({
        "id": 1, "sessionId": "SID-1", "method": "Network.enable", "params": {}
    }))
    .await;
    let url = "http://127.0.0.1:7/";
    ctx.process_async(json!({
        "id": 2, "sessionId": "SID-1", "method": "Page.navigate", "params": {"url": url}
    }))
    .await;
    wait_until_message(
        &mut ctx,
        Some("SID-1"),
        "error page stopped loading",
        |message| message["method"] == "Page.frameStoppedLoading",
    )
    .await;

    let response = ctx.sent.iter().find(|message| message["id"] == 2).unwrap();
    assert_eq!(response["result"]["errorText"], "net::ERR_UNSAFE_PORT");
    let failure = ctx
        .sent
        .iter()
        .find(|message| message["method"] == "Network.loadingFailed")
        .unwrap();
    assert_eq!(failure["params"]["errorText"], "net::ERR_UNSAFE_PORT");
    let navigated = ctx
        .sent
        .iter()
        .find(|message| message["method"] == "Page.frameNavigated")
        .unwrap();
    let frame = &navigated["params"]["frame"];
    assert_eq!(frame["unreachableUrl"], url);
    assert_eq!(frame["loaderId"], response["result"]["loaderId"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn navigate_failure_commits_error_document_with_visible_unreachable_url() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID-1", "TID-1", "SID-1", "about:blank");
    ctx.enable_page_events_for_test(Some("SID-1"));
    let committed_document_token = ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .unwrap()
            .start_document_navigation_for_active_target("LOADER-committed".to_owned())
            .expect("active target should start committed document navigation")
    });
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .unwrap()
            .commit_document_navigation_if_matches(&committed_document_token)
    });

    let unreachable_url = format!("http://{addr}/missing");
    let navigate = async {
        ctx.process_async(json!({
            "id": 231,
            "method": "Page.navigate",
            "sessionId": "SID-1",
            "params": { "url": unreachable_url }
        }))
        .await;
        wait_until_message(
            &mut ctx,
            Some("SID-1"),
            "network error Document stopped loading",
            |message| message["method"] == json!("Page.frameStoppedLoading"),
        )
        .await;
    };
    // Keep the address reserved for the recovery request.
    let reject_connections = async {
        loop {
            let (connection, _) = listener.accept().await.unwrap();
            drop(connection);
        }
    };
    tokio::select! {
        () = navigate => {},
        () = reject_connections => unreachable!("connections are rejected until navigation fails"),
    }

    let response = ctx
        .sent
        .iter()
        .find(|message| message["id"] == json!(231))
        .expect("Page.navigate response");
    assert_eq!(response["id"], 231);
    assert_eq!(response["result"]["frameId"], "TID-1");
    assert!(response["result"]["loaderId"].is_string());
    assert_eq!(response["result"]["isDownload"], false);
    assert!(response["result"]["errorText"].is_string());
    ctx.with_fixture(|conn| {
        assert!(
            !conn
                .browser_context
                .as_ref()
                .unwrap()
                .accepts_document_body_completion_event(&committed_document_token),
            "ordinary navigation load failures must invalidate the previously committed document"
        )
    });

    let messages = ctx.take_all();
    let frame_navigated = messages
        .iter()
        .find(|message| message["method"] == json!("Page.frameNavigated"))
        .unwrap_or_else(|| panic!("error Document should commit a frame: {messages:?}"));
    assert_eq!(
        frame_navigated["params"]["frame"]["url"],
        NETWORK_ERROR_PAGE_URL
    );
    assert_eq!(
        frame_navigated["params"]["frame"]["unreachableUrl"],
        unreachable_url
    );
    assert_eq!(frame_navigated["params"]["frame"]["securityOrigin"], "://");
    assert_eq!(
        frame_navigated["params"]["frame"]["secureContextType"],
        "InsecureScheme"
    );
    for method in [
        "Page.domContentEventFired",
        "Page.loadEventFired",
        "Page.frameStoppedLoading",
    ] {
        assert!(
            messages
                .iter()
                .any(|message| message["method"] == json!(method)),
            "error Document should complete {method}: {messages:?}"
        );
    }
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .expect("browser context")
                .visible_url(),
            unreachable_url
        )
    });

    ctx.process_async(json!({
        "id": 233,
        "method": "Page.getNavigationHistory",
        "sessionId": "SID-1"
    }))
    .await;
    let history = take_response_by_id(&mut ctx, 233);
    let current_index = history["result"]["currentIndex"]
        .as_u64()
        .expect("current history index") as usize;
    assert_eq!(
        history["result"]["entries"][current_index]["url"],
        unreachable_url
    );

    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/missing",
                axum::routing::get(|| async { axum::response::Html("<p>Recovered</p>") }),
            ),
        )
        .await
        .unwrap();
    });
    let retry_url = format!("{unreachable_url}#recovered");
    ctx.process_and_wait_for_response_async(json!({
        "id": 234,
        "method": "Page.navigate",
        "sessionId": "SID-1",
        "params": { "url": retry_url }
    }))
    .await;
    let retry = take_response_by_id(&mut ctx, 234);
    assert!(retry["result"]["loaderId"].is_string(), "{retry}");
    assert!(retry["result"]["errorText"].is_null(), "{retry}");
    wait_until_message(
        &mut ctx,
        Some("SID-1"),
        "successful commit after the error Document",
        |message| {
            message["method"] == "Page.frameNavigated"
                && message["params"]["frame"]["url"] == retry_url
        },
    )
    .await;
    assert!(
        loaded_page_html_for_test(&mut ctx)
            .await
            .contains("Recovered")
    );
    server.abort();
}
