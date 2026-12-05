use super::*;

#[derive(Clone, Copy)]
enum NavigationAtDisconnect {
    AwaitingHeaders,
    StreamingBody,
    StartedByScript,
    WithoutFrontend,
}

#[tokio::test]
async fn websocket_cdp_navigation_survives_disconnect_before_response_headers() {
    assert_navigation_survives_disconnect(NavigationAtDisconnect::AwaitingHeaders).await;
}

#[tokio::test]
async fn websocket_cdp_navigation_survives_disconnect_after_navigate_reply() {
    assert_navigation_survives_disconnect(NavigationAtDisconnect::StreamingBody).await;
}

#[tokio::test]
async fn websocket_cdp_navigation_survives_disconnect_after_script_navigation() {
    assert_navigation_survives_disconnect(NavigationAtDisconnect::StartedByScript).await;
}

#[tokio::test]
async fn websocket_cdp_navigation_finishes_without_a_frontend() {
    assert_navigation_survives_disconnect(NavigationAtDisconnect::WithoutFrontend).await;
}

async fn assert_navigation_survives_disconnect(phase: NavigationAtDisconnect) {
    let requested = Arc::new(tokio::sync::Notify::new());
    let release_response = Arc::new(tokio::sync::Notify::new());
    let finished = Arc::new(tokio::sync::Notify::new());
    let without_frontend = matches!(phase, NavigationAtDisconnect::WithoutFrontend);
    let fixture = Router::new()
        .route(
            "/source",
            get(|| async { axum::response::Html("<title>Source</title>") }),
        )
        .route(
            "/destination",
            get({
                let requested = requested.clone();
                let release_response = release_response.clone();
                move || {
                    let requested = requested.clone();
                    let release_response = release_response.clone();
                    async move {
                        const HEAD: &str = "<!doctype html><title>Destination</title>";
                        const TAIL: &str = "<main id='destination'>new document</main>";
                        requested.notify_one();
                        let body = if matches!(phase, NavigationAtDisconnect::StreamingBody) {
                            Body::from_stream(
                                futures_util::stream::iter([Ok::<_, std::io::Error>(HEAD)]).chain(
                                    futures_util::stream::once(async move {
                                        release_response.notified().await;
                                        Ok(TAIL)
                                    }),
                                ),
                            )
                        } else {
                            release_response.notified().await;
                            let load_probe = if without_frontend {
                                "<script>addEventListener('load', () => {
                                    setTimeout(() => fetch('/finished'), 0);
                                }, {once: true})</script>"
                            } else {
                                ""
                            };
                            Body::from([HEAD, TAIL, load_probe].concat())
                        };
                        ([(header::CONTENT_TYPE, "text/html")], body)
                    }
                }
            }),
        )
        .route(
            "/finished",
            get({
                let finished = finished.clone();
                move || async move {
                    finished.notify_one();
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "navigation-disconnect");
    let (addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(addr).await.unwrap();
    let (mut original, _) = connect_async(&endpoint).await.unwrap();
    let source = format!("http://localhost:{}/source", fixture_addr.port());
    let destination = format!("http://{fixture_addr}/destination");
    let session_id = cdp_create_default_session_and_navigate(&mut original, &source).await;
    let targets = send_cdp_command(&mut original, 6, "Target.getTargets", None, json!({})).await;
    let target_id = targets.last().unwrap()["result"]["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|target| target["url"] == source)
        .and_then(|target| target["targetId"].as_str())
        .expect("target with the source document");

    match phase {
        NavigationAtDisconnect::StartedByScript => {
            let result = send_cdp_command(
                &mut original,
                7,
                "Runtime.evaluate",
                Some(&session_id),
                json!({"expression": format!("location.href = {}", json!(destination))}),
            )
            .await;
            assert_eq!(
                result.last().unwrap()["result"]["result"]["value"],
                destination
            );
        }
        NavigationAtDisconnect::AwaitingHeaders
        | NavigationAtDisconnect::StreamingBody
        | NavigationAtDisconnect::WithoutFrontend => {
            send_cdp_command_without_wait(
                &mut original,
                7,
                "Page.navigate",
                Some(&session_id),
                json!({"url": destination}),
            )
            .await;
        }
    }
    timeout(Duration::from_secs(10), requested.notified())
        .await
        .expect("the fixture must receive the destination request before disconnect");
    if matches!(phase, NavigationAtDisconnect::StreamingBody) {
        let reply = recv_until_id(&mut original, 7).await;
        assert!(
            reply.last().unwrap()["result"]["loaderId"].is_string(),
            "{reply:?}"
        );
    }
    if without_frontend {
        let detached = send_cdp_command(
            &mut original,
            8,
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
        let info = send_cdp_command(
            &mut original,
            9,
            "Target.getTargetInfo",
            None,
            json!({"targetId": target_id}),
        )
        .await;
        assert_eq!(
            info.last().unwrap()["result"]["targetInfo"]["attached"],
            false
        );
    }
    close_navigation_socket(&mut original).await;
    if without_frontend {
        release_response.notify_one();
        timeout(Duration::from_secs(10), finished.notified())
            .await
            .expect("the load handler's timer must run before attaching another frontend");
    }

    let (mut replacement, _) = connect_async(&endpoint).await.unwrap();
    let attached = send_cdp_command(
        &mut replacement,
        1,
        "Target.attachToTarget",
        None,
        json!({"targetId": target_id, "flatten": true}),
    )
    .await;
    let new_session_id = attached.last().unwrap()["result"]["sessionId"]
        .as_str()
        .expect("reattach to the same target");
    assert_ne!(new_session_id, session_id);
    if !without_frontend {
        release_response.notify_one();
    }

    let expression = if without_frontend {
        "[location.href, document.querySelector('#destination').textContent, document.readyState]"
    } else {
        "new Promise(resolve => {
            const read = () => resolve([location.href,
                document.querySelector('#destination')?.textContent, document.readyState]);
            if (document.readyState === 'complete') read();
            else addEventListener('load', read, {once: true});
        })"
    };
    let result = send_cdp_command(
        &mut replacement,
        7,
        "Runtime.evaluate",
        Some(new_session_id),
        json!({
            "expression": expression,
            "awaitPromise": !without_frontend,
            "returnByValue": true,
        }),
    )
    .await;
    let response = result.last().unwrap();
    assert_eq!(response["sessionId"], new_session_id);
    assert_eq!(
        response["result"]["result"]["value"],
        json!([destination, "new document", "complete"]),
        "{result:?}"
    );
    let _ = replacement.close(None).await;
    abort_test_cdp_server(server).await;
}

pub(super) async fn close_navigation_socket(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
    socket.close(None).await.unwrap();
    timeout(Duration::from_secs(10), async {
        while let Some(message) = socket.next().await {
            if matches!(message.unwrap(), WsMessage::Close(_)) {
                break;
            }
        }
    })
    .await
    .expect("the server must observe disconnect while the response is held");
}

#[tokio::test]
async fn websocket_cdp_navigation_remains_observable_after_initiator_disconnects() {
    const HTML: &str = "<!doctype html><main id='destination'>observed document</main>";
    let requested = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = Router::new().route(
        "/observed",
        get({
            let requested = requested.clone();
            let release = release.clone();
            move || async move {
                requested.notify_one();
                release.notified().await;
                axum::response::Html(HTML)
            }
        }),
    );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "navigation-observer");
    let destination = format!("http://{fixture_addr}/observed");
    let (addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(addr).await.unwrap();
    let (mut original, _) = connect_async(&endpoint).await.unwrap();
    let (mut observer, _) = connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut original, 1).await;
    let target = cdp_create_attached_target(&mut original, 2, &context).await;
    let attached = send_cdp_command(
        &mut observer,
        1,
        "Target.attachToTarget",
        None,
        json!({"targetId": target.target_id, "flatten": true}),
    )
    .await;
    let session_id = attached.last().unwrap()["result"]["sessionId"]
        .as_str()
        .expect("observer session");
    assert_ne!(session_id, target.session_id);
    let enabled = send_cdp_command(
        &mut observer,
        2,
        "Network.enable",
        Some(session_id),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}));
    let runtime = send_cdp_command(
        &mut observer,
        3,
        "Runtime.enable",
        Some(session_id),
        json!({}),
    )
    .await;
    let mut initial_context = runtime
        .iter()
        .find(|message| {
            message["method"] == "Runtime.executionContextCreated"
                && message["params"]["context"]["auxData"]["isDefault"] == true
        })
        .cloned();
    if initial_context.is_none() {
        initial_context = recv_until_match(&mut observer, |message| {
            message["method"] == "Runtime.executionContextCreated"
                && message["params"]["context"]["auxData"]["isDefault"] == true
        })
        .await
        .pop();
    }
    let old_context = initial_context.unwrap()["params"]["context"]["uniqueId"].clone();
    assert!(old_context.is_string());

    send_cdp_command_without_wait(
        &mut original,
        7,
        "Page.navigate",
        Some(&target.session_id),
        json!({"url": destination}),
    )
    .await;
    timeout(Duration::from_secs(10), requested.notified())
        .await
        .expect("navigation must reach the fixture before disconnect");
    let sent = recv_until_match(&mut observer, |message| {
        message["method"] == "Network.requestWillBeSent"
            && message["sessionId"] == session_id
            && message["params"]["request"]["url"] == destination
    })
    .await;
    let request_id = &sent.last().unwrap()["params"]["requestId"];
    assert!(request_id.is_string());
    close_navigation_socket(&mut original).await;
    release.notify_one();

    let mut finished = false;
    let mut context_id = None;
    let events = recv_until_match(&mut observer, |message| {
        if message["sessionId"] == session_id {
            if message["method"] == "Network.loadingFinished"
                && message["params"]["requestId"] == *request_id
            {
                finished = true;
            }
            if message["method"] == "Runtime.executionContextCreated"
                && message["params"]["context"]["auxData"]["isDefault"] == true
                && message["params"]["context"]["uniqueId"] != old_context
            {
                context_id = message["params"]["context"]["id"].as_i64();
            }
        }
        finished && context_id.is_some()
    })
    .await;
    let body = send_cdp_command(
        &mut observer,
        4,
        "Network.getResponseBody",
        Some(session_id),
        json!({"requestId": request_id}),
    )
    .await;
    assert_eq!(
        body.last().unwrap()["result"],
        json!({"body": HTML, "base64Encoded": false}),
        "{body:?}"
    );
    assert!(
        sent.iter()
            .chain(&events)
            .chain(&body)
            .all(|message| message["id"] != 7),
        "the observer must never receive the source session's response"
    );
    let evaluated = send_cdp_command(
        &mut observer,
        7,
        "Runtime.evaluate",
        Some(session_id),
        json!({
            "contextId": context_id.unwrap(),
            "expression": "[location.href, document.querySelector('#destination').textContent]",
            "returnByValue": true,
        }),
    )
    .await;
    let reply = evaluated.last().unwrap();
    assert_eq!(reply["sessionId"], session_id);
    assert_eq!(
        reply["result"]["result"]["value"],
        json!([destination, "observed document"]),
        "{evaluated:?}"
    );
    let _ = observer.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_fragment_navigation_preserves_a_pending_document_request() {
    let requested = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = Router::new()
        .route(
            "/current",
            get(|| async { axum::response::Html("<title>Current</title>") }),
        )
        .route(
            "/next",
            get({
                let requested = requested.clone();
                let release = release.clone();
                move || {
                    let requested = requested.clone();
                    let release = release.clone();
                    async move {
                        requested.notify_one();
                        release.notified().await;
                        axum::response::Html("<title>Next</title>")
                    }
                }
            }),
        );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "pending-fragment");
    let current = format!("http://{fixture_addr}/current");
    let fragment = format!("{current}#section");
    let next = format!("http://{fixture_addr}/next");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let session = cdp_create_default_session_and_navigate(&mut socket, &current).await;
    send_cdp_command(&mut socket, 6, "Network.enable", Some(&session), json!({})).await;
    send_cdp_command_without_wait(
        &mut socket,
        7,
        "Page.navigate",
        Some(&session),
        json!({"url": next}),
    )
    .await;
    timeout(Duration::from_secs(10), requested.notified())
        .await
        .expect("the next document is waiting for response headers");

    let mut observed = send_cdp_command(
        &mut socket,
        8,
        "Page.navigate",
        Some(&session),
        json!({"url": fragment}),
    )
    .await;
    let result = &observed.last().unwrap()["result"];
    assert!(result["frameId"].is_string(), "{observed:?}");
    assert!(result.get("loaderId").is_none(), "{observed:?}");
    assert!(result.get("errorText").is_none(), "{observed:?}");
    let frame_id = result["frameId"].clone();
    let history = send_cdp_command(
        &mut socket,
        9,
        "Page.getNavigationHistory",
        Some(&session),
        json!({}),
    )
    .await;
    let result = &history.last().unwrap()["result"];
    let entries = result["entries"].as_array().unwrap();
    let index = result["currentIndex"].as_u64().unwrap() as usize;
    assert_eq!(entries[index - 1]["url"], current, "{history:?}");
    assert_eq!(entries[index]["url"], fragment, "{history:?}");
    observed.extend(history);
    let target = send_cdp_command(
        &mut socket,
        10,
        "Target.getTargetInfo",
        None,
        json!({"targetId": frame_id}),
    )
    .await;
    assert_eq!(
        target.last().unwrap()["result"]["targetInfo"]["url"],
        fragment
    );
    observed.extend(target);
    assert!(
        !observed.iter().any(|message| message["id"] == 7),
        "{observed:?}"
    );
    let within_document = |message: &serde_json::Value| {
        message["method"] == "Page.navigatedWithinDocument" && message["sessionId"] == session
    };
    let event = observed
        .iter()
        .find(|message| within_document(message))
        .unwrap_or_else(|| {
            panic!("the fragment event must arrive while the request is pending: {observed:?}")
        });
    assert_eq!(
        event["params"],
        json!({"frameId": frame_id, "url": fragment, "navigationType": "fragment"})
    );

    release.notify_one();
    let mut committed = false;
    let mut replied = false;
    observed.extend(
        recv_until_match(&mut socket, |message| {
            committed |= message["method"] == "Page.frameNavigated"
                && message["sessionId"] == session
                && message["params"]["frame"]["url"] == next;
            replied |= message["id"] == 7;
            committed && replied
        })
        .await,
    );
    let next_result = &observed.iter().find(|message| message["id"] == 7).unwrap()["result"];
    assert!(next_result["loaderId"].is_string(), "{observed:?}");
    assert!(next_result.get("errorText").is_none(), "{observed:?}");
    let requests = observed
        .iter()
        .filter(|message| {
            message["method"] == "Network.requestWillBeSent"
                && message["sessionId"] == session
                && message["params"]["request"]["url"] == next
        })
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 1, "{observed:?}");
    assert_eq!(requests[0]["params"]["loaderId"], next_result["loaderId"]);
    assert_eq!(
        observed
            .iter()
            .filter(|message| within_document(message))
            .count(),
        1,
        "{observed:?}"
    );
    let _ = socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_discovery_tracks_pending_initial_navigation_until_stop() {
    let first_requested = Arc::new(tokio::sync::Notify::new());
    let second_requested = Arc::new(tokio::sync::Notify::new());
    let mut fixture = Router::new();
    for (path, requested) in [
        ("/first", first_requested.clone()),
        ("/second", second_requested.clone()),
    ] {
        fixture = fixture.route(
            path,
            get(move || {
                let requested = requested.clone();
                async move {
                    requested.notify_one();
                    std::future::pending::<axum::response::Html<&'static str>>().await
                }
            }),
        );
    }
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "pending-preview");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &context).await;
    send_cdp_command(
        &mut socket,
        4,
        "Target.setDiscoverTargets",
        None,
        json!({"discover": true}),
    )
    .await;
    let target_info_changed = |message: &&serde_json::Value| {
        message["method"] == "Target.targetInfoChanged"
            && message["params"]["targetInfo"]["targetId"] == session.target_id
    };
    for (id, path, requested) in [
        (10, "/first", first_requested),
        (12, "/second", second_requested),
    ] {
        let url = format!("http://{fixture_addr}{path}");
        send_cdp_command_without_wait(
            &mut socket,
            id,
            "Page.navigate",
            Some(&session.session_id),
            json!({"url": url}),
        )
        .await;
        timeout(Duration::from_secs(10), requested.notified())
            .await
            .expect("navigation is waiting for response headers");
        let snapshot = send_cdp_command(
            &mut socket,
            id + 1,
            "Target.getTargetInfo",
            None,
            json!({"targetId": session.target_id}),
        )
        .await;
        let target_info = &snapshot.last().unwrap()["result"]["targetInfo"];
        assert_eq!(target_info["url"], url, "{snapshot:?}");
        let changes = snapshot
            .iter()
            .filter(target_info_changed)
            .collect::<Vec<_>>();
        assert_eq!(changes.len(), 1, "{snapshot:?}");
        assert_eq!(&changes[0]["params"]["targetInfo"], target_info);
    }
    let mut stopped = send_cdp_command(
        &mut socket,
        14,
        "Page.stopLoading",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    assert!(
        stopped.last().unwrap().get("result").is_some(),
        "{stopped:?}"
    );
    stopped.extend(
        send_cdp_command(
            &mut socket,
            15,
            "Target.getTargetInfo",
            None,
            json!({"targetId": session.target_id}),
        )
        .await,
    );
    let target_info = &stopped.last().unwrap()["result"]["targetInfo"];
    assert_eq!(target_info["url"], "about:blank", "{stopped:?}");
    let changes = stopped
        .iter()
        .filter(target_info_changed)
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 1, "{stopped:?}");
    assert_eq!(&changes[0]["params"]["targetInfo"], target_info);
    let _ = socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_discovery_restores_initial_url_for_download_navigation() {
    let requested = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fixture = Router::new().route(
        "/download",
        get({
            let requested = requested.clone();
            let release = release.clone();
            move || {
                let requested = requested.clone();
                let release = release.clone();
                async move {
                    requested.notify_one();
                    release.notified().await;
                    (
                        [
                            (axum::http::header::CONTENT_TYPE, "application/octet-stream"),
                            (
                                axum::http::header::CONTENT_DISPOSITION,
                                "attachment; filename=test.bin",
                            ),
                        ],
                        "download",
                    )
                }
            }
        }),
    );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "download-preview");
    let download = format!("http://{fixture_addr}/download");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &context).await;
    let download_dir = TempDir::new("download-preview");
    for (id, method, session_id, params) in [
        (
            4,
            "Target.setDiscoverTargets",
            None,
            json!({"discover": true}),
        ),
        (
            5,
            "Page.enable",
            Some(session.session_id.as_str()),
            json!({}),
        ),
        (
            9,
            "Browser.setDownloadBehavior",
            None,
            json!({"browserContextId": context, "behavior": "allow", "eventsEnabled": true,
                   "downloadPath": download_dir.path}),
        ),
    ] {
        let messages = send_cdp_command(&mut socket, id, method, session_id, params).await;
        assert!(
            messages.last().unwrap().get("result").is_some(),
            "{messages:?}"
        );
    }
    send_cdp_command_without_wait(
        &mut socket,
        6,
        "Page.navigate",
        Some(&session.session_id),
        json!({"url": download}),
    )
    .await;
    timeout(Duration::from_secs(10), requested.notified())
        .await
        .expect("attachment response is pending");
    let target_info = send_cdp_command(
        &mut socket,
        7,
        "Target.getTargetInfo",
        None,
        json!({"targetId": session.target_id}),
    )
    .await;
    assert_eq!(
        target_info.last().unwrap()["result"]["targetInfo"]["url"],
        download
    );
    let mut observed = target_info;
    release.notify_one();
    let response = recv_until_match(&mut socket, |message| message["id"] == 6).await;
    let result = &response.last().unwrap()["result"];
    assert_eq!(result["isDownload"], true, "{response:?}");
    assert!(result.get("loaderId").is_none(), "{response:?}");
    observed.extend(response);
    observed.extend(
        send_cdp_command(
            &mut socket,
            8,
            "Target.getTargetInfo",
            None,
            json!({"targetId": session.target_id}),
        )
        .await,
    );
    let target_info = &observed.last().unwrap()["result"]["targetInfo"];
    assert_eq!(target_info["url"], "about:blank", "{observed:?}");
    let changes = observed
        .iter()
        .filter(|message| {
            message["method"] == "Target.targetInfoChanged"
                && message["params"]["targetInfo"]["targetId"] == session.target_id
        })
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 2, "{observed:?}");
    assert_eq!(changes[0]["params"]["targetInfo"]["url"], download);
    assert_eq!(&changes[1]["params"]["targetInfo"], target_info);
    let completed = |message: &serde_json::Value| {
        message["method"] == "Browser.downloadProgress" && message["params"]["state"] == "completed"
    };
    if !observed.iter().any(completed) {
        observed.extend(recv_until_match(&mut socket, completed).await);
    }
    assert_eq!(
        std::fs::read(download_dir.path.join("test.bin")).unwrap(),
        b"download"
    );
    assert!(
        !observed.iter().any(|message| {
            message["method"] == "Page.frameNavigated" && message["sessionId"] == session.session_id
        }),
        "{observed:?}"
    );
    let _ = socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_evaluate_after_cross_document_history_back() {
    let fixture = Router::new()
        .route(
            "/first",
            get(|| async { axum::response::Html("<title>First</title>") }),
        )
        .route(
            "/second",
            get(|| async { axum::response::Html("<title>Second</title>") }),
        );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "history-back-evaluate");
    let first_url = format!("http://{fixture_addr}/first");
    let second_url = format!("http://{fixture_addr}/second");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");
    let session_id = cdp_create_default_session_and_navigate(&mut socket, &first_url).await;
    cdp_navigate_and_wait_for_load(&mut socket, 6, &session_id, &second_url).await;
    assert_eq!(
        cdp_runtime_evaluate_string(&mut socket, &session_id, 7, "history.back(); 'queued'").await,
        "queued"
    );
    // Send the next evaluation immediately, without waiting for a load event
    // or sending another command that could advance navigation bookkeeping.
    let evaluated = tokio::time::timeout(
        Duration::from_secs(5),
        cdp_runtime_evaluate_string(&mut socket, &session_id, 8, "location.href"),
    )
    .await
    .expect("CDP evaluation must respond after cross-document history.back()");
    assert!(evaluated == first_url || evaluated == second_url);
    wait_for_cdp_runtime_string(&mut socket, &session_id, 9, "location.href", &first_url).await;

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

#[tokio::test]
async fn websocket_cdp_queued_evaluations_resume_after_renderer_history_navigation() {
    let restoring = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let restore_requested = Arc::new(tokio::sync::Notify::new());
    let release_restore = Arc::new(tokio::sync::Notify::new());
    let fixture = Router::new()
        .route(
            "/first",
            get({
                let restoring = Arc::clone(&restoring);
                let restore_requested = Arc::clone(&restore_requested);
                let release_restore = Arc::clone(&release_restore);
                move || {
                    let restoring = Arc::clone(&restoring);
                    let restore_requested = Arc::clone(&restore_requested);
                    let release_restore = Arc::clone(&release_restore);
                    async move {
                        if restoring.load(std::sync::atomic::Ordering::SeqCst) {
                            restore_requested.notify_one();
                            release_restore.notified().await;
                        }
                        axum::response::Html("<title>First</title>")
                    }
                }
            }),
        )
        .route(
            "/second",
            get(|| async { axum::response::Html("<title>Second</title>") }),
        );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture, "queued-history-evaluate");
    let first_url = format!("http://{fixture_addr}/first");
    let second_url = format!("http://{fixture_addr}/second");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");
    let session_id = cdp_create_default_session_and_navigate(&mut socket, &first_url).await;
    cdp_navigate_and_wait_for_load(&mut socket, 6, &session_id, &second_url).await;
    restoring.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        cdp_runtime_evaluate_string(&mut socket, &session_id, 7, "history.back(); 'queued'").await,
        "queued"
    );
    tokio::time::timeout(Duration::from_secs(5), restore_requested.notified())
        .await
        .expect("history.back() must request the first document");

    for (id, method, params) in [
        (
            8,
            "Runtime.evaluate",
            json!({"expression": "location.href"}),
        ),
        (
            9,
            "Runtime.callFunctionOn",
            json!({"functionDeclaration": "function() { return document.title; }"}),
        ),
    ] {
        send_cdp_command_without_wait(&mut socket, id, method, Some(&session_id), params).await;
    }
    // A browser command provides a protocol barrier: both evaluations have
    // reached the actor while the navigation's response is still held.
    let before_restore =
        send_cdp_command(&mut socket, 10, "Browser.getVersion", None, json!({})).await;
    assert!(
        before_restore
            .iter()
            .all(|message| message["id"] != 8 && message["id"] != 9),
        "evaluations must wait for the pending document: {before_restore:?}"
    );
    release_restore.notify_one();
    let mut pending_ids = std::collections::HashSet::from([8_u64, 9]);
    let messages = tokio::time::timeout(
        Duration::from_secs(5),
        recv_until_match(&mut socket, |message| {
            if let Some(id) = message["id"].as_u64() {
                pending_ids.remove(&id);
            }
            pending_ids.is_empty()
        }),
    )
    .await
    .expect("queued evaluations must resume without another client command");
    for (id, expected) in [(8, first_url.as_str()), (9, "First")] {
        let response = messages
            .iter()
            .find(|message| message["id"] == id)
            .unwrap_or_else(|| panic!("missing evaluation {id}: {messages:?}"));
        assert_eq!(response["result"]["result"]["value"], expected);
    }

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

#[tokio::test]
async fn websocket_cdp_runtime_control_command_waits_for_navigation_attachment_cutover() {
    let release_tail = Arc::new(tokio::sync::Notify::new());
    let (fixture_addr, fixture_server) =
        spawn_response_stage_streaming_document_fixture_server(Arc::clone(&release_tail)).await;

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let initial_runtime = send_cdp_command(
        &mut socket,
        40,
        "Runtime.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let old_isolate_messages = send_cdp_command(
        &mut socket,
        4,
        "Runtime.getIsolateId",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let old_context_id = initial_runtime
        .iter()
        .chain(&old_isolate_messages)
        .find(|message| {
            message["method"] == "Runtime.executionContextCreated"
                && message["params"]["context"]["auxData"]["isDefault"] == true
        })
        .expect("initial default execution context")["params"]["context"]["uniqueId"]
        .clone();
    let old_isolate_id = old_isolate_messages
        .iter()
        .find(|message| message["id"] == json!(4_u64))
        .and_then(|message| message["result"]["id"].as_str())
        .expect("initial Runtime.getIsolateId")
        .to_owned();

    socket
        .send(WsMessage::Text(
            json!({
                "id": 5_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": format!("http://{fixture_addr}/") }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Runtime.getIsolateId",
                "sessionId": session.session_id,
                "params": {}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send suspended Runtime.getIsolateId");
    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Browser.getVersion",
                "params": {}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send navigation-independent Browser.getVersion");

    let before_resume = recv_until_id(&mut socket, 7).await;
    assert!(
        !before_resume
            .iter()
            .any(|message| message["id"] == json!(6_u64)),
        "Runtime control command must remain queued while the document attachment is suspended: \
         {before_resume:#?}"
    );

    release_tail.notify_one();
    let resumed_messages = recv_until_id(&mut socket, 6).await;
    assert!(
        before_resume
            .iter()
            .chain(&resumed_messages)
            .any(|message| message["id"] == json!(5_u64) && message.get("error").is_none()),
        "streaming Page.navigate should complete successfully after the body tail: \
         {resumed_messages:#?}"
    );
    let resumed = resumed_messages
        .iter()
        .find(|message| message["id"] == json!(6_u64))
        .expect("resumed Runtime.getIsolateId response");
    assert!(
        resumed.get("error").is_none(),
        "resumed Runtime.getIsolateId should succeed: {resumed_messages:#?}"
    );
    let new_isolate_id = resumed["result"]["id"]
        .as_str()
        .expect("replacement Runtime.getIsolateId");
    assert_eq!(
        new_isolate_id, old_isolate_id,
        "Document replacement must retain the Page's isolate"
    );
    let cutover = before_resume
        .iter()
        .chain(&resumed_messages)
        .collect::<Vec<_>>();
    let new_context_index = cutover
        .iter()
        .position(|message| {
            message["method"] == "Runtime.executionContextCreated"
                && message["params"]["context"]["auxData"]["isDefault"] == true
                && message["params"]["context"]["uniqueId"] != old_context_id
        })
        .expect("replacement default execution context");
    let control_reply_index = cutover
        .iter()
        .position(|message| message["id"] == 6)
        .unwrap();
    assert!(
        new_context_index < control_reply_index,
        "queued control command must complete after the new Document's context is published: {cutover:#?}"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_navigation_suspension_matches_chromium_io_command_routing() {
    let request_received = Arc::new(tokio::sync::Notify::new());
    let release_response = Arc::new(tokio::sync::Notify::new());
    let fixture_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind pre-commit navigation fixture listener");
    let fixture_addr = fixture_listener
        .local_addr()
        .expect("pre-commit navigation fixture addr");
    let fixture_server = {
        let request_received = Arc::clone(&request_received);
        let release_response = Arc::clone(&release_response);
        tokio::spawn(async move {
            let (mut stream, _) = fixture_listener
                .accept()
                .await
                .expect("accept pre-commit navigation request");
            let mut request = Vec::new();
            let mut buf = [0_u8; 1024];
            loop {
                let read = stream
                    .read(&mut buf)
                    .await
                    .expect("read pre-commit navigation request");
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buf[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            request_received.notify_one();
            release_response.notified().await;
            let body = b"<!doctype html><html><body><main>replacement</main></body></html>";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("write pre-commit navigation response head");
            stream
                .write_all(body)
                .await
                .expect("write pre-commit navigation response body");
        })
    };

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");
    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let debugger_enable = send_cdp_command(
        &mut socket,
        3,
        "Debugger.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    assert!(
        debugger_enable
            .iter()
            .any(|message| { message["id"] == json!(3_u64) && message.get("error").is_none() })
    );
    let performance_enable = send_cdp_command(
        &mut socket,
        4,
        "Performance.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    assert!(
        performance_enable
            .iter()
            .any(|message| { message["id"] == json!(4_u64) && message.get("error").is_none() })
    );
    let evaluated = send_cdp_command(
        &mut socket,
        10,
        "Runtime.evaluate",
        Some(&session.session_id),
        json!({
            "expression": "function moliSuspendedSocketSource() { return 10; }\n//# sourceURL=moli-suspended-socket-source.js"
        }),
    )
    .await;
    assert!(
        evaluated
            .iter()
            .any(|message| { message["id"] == json!(10_u64) && message.get("error").is_none() })
    );
    let script_id = evaluated
        .iter()
        .find(|message| {
            message["method"] == json!("Debugger.scriptParsed")
                && message["params"]["url"] == json!("moli-suspended-socket-source.js")
        })
        .and_then(|message| message["params"]["scriptId"].as_str())
        .map(str::to_owned)
        .expect("Debugger.scriptParsed for the pre-navigation source");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 5_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": format!("http://{fixture_addr}/") }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    timeout(Duration::from_secs(5), request_received.notified())
        .await
        .expect("main-document request should reach the pre-commit fixture");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Debugger.enable",
                "sessionId": session.session_id,
                "params": {}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send suspended Debugger.enable");

    let mut before_commit = timeout(
        Duration::from_secs(5),
        send_cdp_command(
            &mut socket,
            7,
            "Performance.getMetrics",
            Some(&session.session_id),
            json!({}),
        ),
    )
    .await
    .expect("Performance.getMetrics must bypass navigation suspension");
    before_commit.extend(
        timeout(
            Duration::from_secs(5),
            send_cdp_command(
                &mut socket,
                8,
                "Runtime.terminateExecution",
                Some(&session.session_id),
                json!({}),
            ),
        )
        .await
        .expect("Runtime.terminateExecution must bypass navigation suspension"),
    );
    let suspended_source = timeout(
        Duration::from_secs(5),
        send_cdp_command(
            &mut socket,
            11,
            "Debugger.getScriptSource",
            Some(&session.session_id),
            json!({"scriptId": script_id}),
        ),
    )
    .await
    .expect("Debugger.getScriptSource must address the suspended renderer");
    assert!(
        suspended_source.iter().any(|message| {
            message["id"] == json!(11_u64)
                && message["result"]["scriptSource"]
                    .as_str()
                    .is_some_and(|source| source.contains("moliSuspendedSocketSource"))
        }),
        "interruptible Debugger source lookup must finish before navigation commit: \
         {suspended_source:#?}"
    );
    before_commit.extend(suspended_source);
    before_commit
        .extend(send_cdp_command(&mut socket, 9, "Browser.getVersion", None, json!({})).await);
    for id in [7_u64, 8, 9, 11] {
        assert!(
            before_commit
                .iter()
                .any(|message| message["id"] == json!(id) && message.get("error").is_none()),
            "Chromium IO-route command {id} should complete before navigation commit: \
             {before_commit:#?}"
        );
    }
    let suspended_document_count = before_commit
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .and_then(|message| message["result"]["metrics"].as_array())
        .and_then(|metrics| {
            metrics
                .iter()
                .find(|metric| metric["name"] == json!("Documents"))
        })
        .and_then(|metric| metric["value"].as_f64())
        .unwrap_or_default();
    assert!(
        suspended_document_count >= 1.0,
        "Performance.getMetrics must snapshot the suspended renderer rather than return the \
         default metric set: {before_commit:#?}"
    );
    assert!(
        before_commit
            .iter()
            .all(|message| message["id"] != json!(6_u64)),
        "ordinary Debugger commands must wait for the replacement attachment: \
         {before_commit:#?}"
    );

    release_response.notify_one();
    let mut after_commit = recv_until_id(&mut socket, 6).await;
    assert!(
        after_commit
            .iter()
            .any(|message| message["id"] == json!(6_u64) && message.get("error").is_none()),
        "Debugger.enable should run on the replacement attachment: {after_commit:#?}"
    );
    if !before_commit
        .iter()
        .chain(&after_commit)
        .any(|message| message["id"] == json!(5_u64))
    {
        after_commit.extend(recv_until_id(&mut socket, 5).await);
    }
    assert!(
        before_commit
            .iter()
            .chain(&after_commit)
            .any(|message| message["id"] == json!(5_u64) && message.get("error").is_none()),
        "released navigation should complete successfully: {after_commit:#?}"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_replacement_retires_hanging_precommit_navigation() {
    const REPLACEMENT_TIMEOUT: Duration = Duration::from_secs(3);

    let hanging_request_received = Arc::new(tokio::sync::Notify::new());
    let request_received_for_route = Arc::clone(&hanging_request_received);
    let fixture_app = Router::new().route(
        "/hang",
        get(move || {
            let request_received_for_route = Arc::clone(&request_received_for_route);
            async move {
                request_received_for_route.notify_one();
                std::future::pending::<()>().await;
                (
                    [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
                    "unreachable",
                )
            }
        }),
    );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "hanging-precommit-replacement");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");
    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    for (id, method, params) in [
        (4_u64, "Page.enable", json!({})),
        (
            5_u64,
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
        ),
    ] {
        let _ = send_cdp_command(&mut socket, id, method, Some(&session.session_id), params).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": format!("http://{fixture_addr}/hang") }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send hanging Page.navigate");
    timeout(REPLACEMENT_TIMEOUT, hanging_request_received.notified())
        .await
        .expect("hanging main-document request should reach the fixture");

    let marker = "moli-hanging-precommit-replacement";
    let replacement_url =
        format!("data:text/html,<title>{marker}</title><main id='marker'>{marker}</main>");
    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": replacement_url }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send replacement Page.navigate");

    let mut replacement_messages = timeout(REPLACEMENT_TIMEOUT, async {
        let mut messages = Vec::new();
        let mut replacement_loader_id = None::<String>;
        loop {
            let message = recv_ws_json(&mut socket).await;
            if message["id"] == json!(7_u64) {
                assert!(
                    message.get("error").is_none(),
                    "replacement Page.navigate must succeed: {message:#?}"
                );
                replacement_loader_id = message["result"]["loaderId"].as_str().map(str::to_owned);
            }
            let reached_replacement_load = replacement_loader_id.as_deref().is_some_and(|loader| {
                message["sessionId"].as_str() == Some(session.session_id.as_str())
                    && message["method"] == json!("Page.lifecycleEvent")
                    && message["params"]["name"] == json!("load")
                    && message["params"]["loaderId"].as_str() == Some(loader)
            });
            messages.push(message);
            if reached_replacement_load {
                break messages;
            }
        }
    })
    .await
    .expect("replacement Document must reach its own load without the hanging response");
    let replacement_loader_id = replacement_messages
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .and_then(|message| message["result"]["loaderId"].as_str())
        .expect("replacement Page.navigate loaderId");
    assert!(
        replacement_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.lifecycleEvent")
                && message["params"]["name"] == json!("DOMContentLoaded")
                && message["params"]["loaderId"].as_str() == Some(replacement_loader_id)
        }),
        "replacement DCL must precede its load: {replacement_messages:#?}"
    );
    if !replacement_messages
        .iter()
        .any(|message| message["id"] == json!(6_u64))
    {
        replacement_messages.extend(
            timeout(REPLACEMENT_TIMEOUT, recv_until_id(&mut socket, 6))
                .await
                .expect("superseded Page.navigate must receive a terminal response"),
        );
    }
    let superseded_response = replacement_messages
        .iter()
        .find(|message| message["id"] == json!(6_u64))
        .expect("superseded Page.navigate response");
    assert!(
        superseded_response.get("error").is_none(),
        "Chromium reports a superseded Page.navigate as a successful command: {superseded_response:#?}"
    );
    assert_eq!(
        superseded_response["result"]["frameId"],
        json!(session.target_id)
    );
    assert_eq!(
        superseded_response["result"]["errorText"],
        json!("net::ERR_ABORTED")
    );
    assert_eq!(superseded_response["result"]["isDownload"], json!(false));
    assert!(superseded_response["result"].get("loaderId").is_none());
    let replacement_document = cdp_runtime_evaluate_string(
        &mut socket,
        &session.session_id,
        8,
        "document.querySelector('#marker')?.textContent",
    )
    .await;
    assert_eq!(replacement_document, marker);

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_renderer_navigation_replaces_pending_response_without_client_commands() {
    let hanging_request_received = Arc::new(tokio::sync::Notify::new());
    let request_received_for_route = Arc::clone(&hanging_request_received);
    let fixture_app = Router::new()
        .route(
            "/source",
            get(|| async { axum::response::Html("<!doctype html><title>source</title>") }),
        )
        .route(
            "/hang",
            get(move || {
                let received = Arc::clone(&request_received_for_route);
                async move {
                    received.notify_one();
                    std::future::pending::<()>().await;
                    axum::response::Html("unreachable")
                }
            }),
        )
        .route(
            "/ready",
            get(move || {
                let received = Arc::clone(&hanging_request_received);
                async move {
                    received.notified().await;
                    "ready"
                }
            }),
        )
        .route(
            "/replacement",
            get(|| async { axum::response::Html("<!doctype html><title>replacement</title>") }),
        );
    let (fixture_addr, _fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "renderer-precommit-replacement");
    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");
    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let _ = send_cdp_command(
        &mut socket,
        4,
        "Page.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let source_url = format!("http://{fixture_addr}/source");
    let replacement_url = format!("http://{fixture_addr}/replacement");
    cdp_navigate_and_wait_for_load(&mut socket, 5, &session.session_id, &source_url).await;

    // Emit a real Runtime observation before the replacement owner action.
    // With Runtime disabled the console call below creates no blocked residence.
    let _ = send_cdp_command(
        &mut socket,
        60,
        "Runtime.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;

    // The response to /ready proves the first navigation reached the server.
    // Both navigations run outside the Runtime command, and no further client
    // command may be needed to publish or execute the replacement action.
    let mut messages = send_cdp_command(
        &mut socket,
        6,
        "Runtime.evaluate",
        Some(&session.session_id),
        json!({
            "expression": r#"
                setTimeout(async () => {
                    location.href = '/hang';
                    await fetch('/ready');
                    console.log('replacing pending navigation');
                    location.href = '/replacement';
                }, 0);
                'scheduled'
            "#,
            "returnByValue": true
        }),
    )
    .await;
    let replacement_loaded = |message: &serde_json::Value| {
        message["sessionId"] == session.session_id && message["method"] == "Page.loadEventFired"
    };
    if !messages.iter().any(replacement_loaded) {
        // /hang never responds, so reaching load proves replacement without
        // imposing a scheduling deadline on a fully parallel test run.
        // This helper only receives events; it sends no extra client commands.
        messages.extend(recv_until_match(&mut socket, replacement_loaded).await);
    }
    let committed_urls = messages
        .iter()
        .filter(|message| {
            message["sessionId"] == session.session_id && message["method"] == "Page.frameNavigated"
        })
        .map(|message| message["params"]["frame"]["url"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(committed_urls, [replacement_url.as_str()]);
    let history = send_cdp_command(
        &mut socket,
        7,
        "Page.getNavigationHistory",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let history = history
        .iter()
        .find(|message| message["id"] == 7)
        .expect("navigation history response");
    let entries = history["result"]["entries"]
        .as_array()
        .expect("browser-owned history entries");
    let urls = entries
        .iter()
        .map(|entry| entry["url"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        urls,
        ["about:blank", source_url.as_str(), replacement_url.as_str()]
    );
    assert_eq!(history["result"]["currentIndex"], json!(2));
    let renderer_history = cdp_runtime_evaluate_string(
        &mut socket,
        &session.session_id,
        8,
        r#"
            (() => {
                const current = navigation.currentEntry;
                const entries = navigation.entries();
                return JSON.stringify({
                    current: current.url,
                    entries: entries.map(entry => entry.url),
                    currentIsLast: current === entries.at(-1),
                });
            })()
        "#,
    )
    .await;
    let renderer_history: serde_json::Value = serde_json::from_str(&renderer_history).unwrap();
    assert_eq!(renderer_history["current"], replacement_url);
    let renderer_entries = renderer_history["entries"].as_array().unwrap();
    assert_eq!(
        renderer_entries
            .iter()
            .filter(|entry| entry.as_str() == Some(replacement_url.as_str()))
            .count(),
        1,
    );
    assert_eq!(renderer_history["currentIsLast"], true);
    assert!(!renderer_entries.contains(&json!(format!("http://{fixture_addr}/hang"))));

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
}

#[tokio::test]
async fn websocket_cdp_runtime_evaluate_after_dcl_is_not_blocked_by_pending_load_stylesheet() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            "<!doctype html><html><head><link rel='stylesheet' href='/slow.css'></head><body><main id='ready'>ready</main></body></html>",
        )
    }
    async fn slow_css() -> impl IntoResponse {
        sleep(Duration::from_secs(60)).await;
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/css")],
            "body { color: black; }",
        )
    }
    let fixture_app = Router::new()
        .route("/", get(page))
        .route("/slow.css", get(slow_css));
    let fixture_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture listener");
    let fixture_addr = fixture_listener.local_addr().expect("fixture addr");
    let fixture_server =
        tokio::spawn(async move { axum::serve(fixture_listener, fixture_app).await });
    let fixture_url = format!("http://{fixture_addr}/");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 1_u64,
                "method": "Target.createTarget",
                "params": { "url": "about:blank" }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send createTarget");
    let create_target = recv_until_id(&mut socket, 1).await;
    let target_id = create_target
        .iter()
        .find(|message| message["id"] == json!(1_u64))
        .and_then(|message| message["result"]["targetId"].as_str())
        .expect("targetId")
        .to_owned();

    socket
        .send(WsMessage::Text(
            json!({
                "id": 2_u64,
                "method": "Target.attachToTarget",
                "params": { "targetId": target_id, "flatten": true }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send attachToTarget");
    let attach = recv_until_id(&mut socket, 2).await;
    let session_id = attach
        .iter()
        .find(|message| message["id"] == json!(2_u64))
        .and_then(|message| message["result"]["sessionId"].as_str())
        .expect("sessionId")
        .to_owned();

    for (id, method) in [
        (3_u64, "Page.enable"),
        (4_u64, "Runtime.enable"),
        (5_u64, "Page.setLifecycleEventsEnabled"),
    ] {
        let params = if method == "Page.setLifecycleEventsEnabled" {
            json!({ "enabled": true })
        } else {
            json!({})
        };
        socket
            .send(WsMessage::Text(
                json!({
                    "id": id,
                    "method": method,
                    "sessionId": session_id,
                    "params": params
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap_or_else(|_| panic!("send {method}"));
        let _ = recv_until_id(&mut socket, id).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Page.navigate",
                "sessionId": session_id,
                "params": { "url": fixture_url }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    let _ = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session_id.as_str())
            && message["method"] == json!("Page.domContentEventFired")
    })
    .await;

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Runtime.evaluate",
                "sessionId": session_id,
                "params": {
                    "expression": "document.querySelector('#ready')?.textContent",
                    "returnByValue": true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Runtime.evaluate");

    let evaluate_messages = recv_until_id(&mut socket, 7).await;
    let evaluate_response = evaluate_messages
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .expect("Runtime.evaluate response");
    assert!(
        evaluate_response.get("error").is_none(),
        "Runtime.evaluate after DOMContentLoaded must not be blocked by pending load work: {evaluate_response}"
    );
    assert_eq!(
        evaluate_response["result"]["result"]["value"],
        json!("ready")
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_dom_query_after_dcl_runs_before_pending_load_and_load_later_fires() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            "<!doctype html><html><head><link rel='stylesheet' href='/slow.css'></head><body><main id='ready'>ready</main></body></html>",
        )
    }
    let stylesheet_requested = Arc::new(tokio::sync::Notify::new());
    let release_stylesheet = Arc::new(tokio::sync::Notify::new());
    let requested_for_route = Arc::clone(&stylesheet_requested);
    let release_for_route = Arc::clone(&release_stylesheet);
    let fixture_app = Router::new().route("/", get(page)).route(
        "/slow.css",
        get(move || {
            let requested_for_route = Arc::clone(&requested_for_route);
            let release_for_route = Arc::clone(&release_for_route);
            async move {
                requested_for_route.notify_one();
                release_for_route.notified().await;
                (
                    [(axum::http::header::CONTENT_TYPE.as_str(), "text/css")],
                    "body { color: black; }",
                )
            }
        }),
    );
    let fixture_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture listener");
    let fixture_addr = fixture_listener.local_addr().expect("fixture addr");
    let fixture_server =
        tokio::spawn(async move { axum::serve(fixture_listener, fixture_app).await });
    let fixture_url = format!("http://{fixture_addr}/");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 1_u64,
                "method": "Target.createTarget",
                "params": { "url": "about:blank" }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send createTarget");
    let create_target = recv_until_id(&mut socket, 1).await;
    let target_id = create_target
        .iter()
        .find(|message| message["id"] == json!(1_u64))
        .and_then(|message| message["result"]["targetId"].as_str())
        .expect("targetId")
        .to_owned();

    socket
        .send(WsMessage::Text(
            json!({
                "id": 2_u64,
                "method": "Target.attachToTarget",
                "params": { "targetId": target_id, "flatten": true }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send attachToTarget");
    let attach = recv_until_id(&mut socket, 2).await;
    let session_id = attach
        .iter()
        .find(|message| message["id"] == json!(2_u64))
        .and_then(|message| message["result"]["sessionId"].as_str())
        .expect("sessionId")
        .to_owned();

    for (id, method) in [
        (3_u64, "Page.enable"),
        (4_u64, "Runtime.enable"),
        (5_u64, "Page.setLifecycleEventsEnabled"),
    ] {
        let params = if method == "Page.setLifecycleEventsEnabled" {
            json!({ "enabled": true })
        } else {
            json!({})
        };
        socket
            .send(WsMessage::Text(
                json!({
                    "id": id,
                    "method": method,
                    "sessionId": session_id,
                    "params": params
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap_or_else(|_| panic!("send {method}"));
        let _ = recv_until_id(&mut socket, id).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Page.navigate",
                "sessionId": session_id,
                "params": { "url": fixture_url }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    let _ = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session_id.as_str())
            && message["method"] == json!("Page.domContentEventFired")
    })
    .await;
    timeout(Duration::from_secs(2), stylesheet_requested.notified())
        .await
        .expect("stylesheet request should be pending before post-DCL DOM queries");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "DOM.getDocument",
                "sessionId": session_id,
                "params": {}
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send DOM.getDocument");
    let document_messages =
        tokio::time::timeout(Duration::from_secs(1), recv_until_id(&mut socket, 7))
            .await
            .expect("DOM.getDocument should return before pending stylesheet completes");
    assert!(
        !document_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "DOM.getDocument only proved non-blocking if it returned before load: {document_messages:#?}"
    );
    let document_response = document_messages
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .expect("DOM.getDocument response");
    assert!(
        document_response.get("error").is_none(),
        "DOM.getDocument after DOMContentLoaded must not be blocked by pending load work: {document_response}"
    );
    let root_id = document_response["result"]["root"]["nodeId"]
        .as_u64()
        .expect("document node id");
    assert!(root_id > 0, "document node id should be non-zero");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 8_u64,
                "method": "DOM.querySelector",
                "sessionId": session_id,
                "params": { "nodeId": root_id, "selector": "#ready" }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send DOM.querySelector");
    let query_messages =
        tokio::time::timeout(Duration::from_secs(1), recv_until_id(&mut socket, 8))
            .await
            .expect("DOM.querySelector should return before pending stylesheet completes");
    assert!(
        !query_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "DOM.querySelector only proved non-blocking if it returned before load: {query_messages:#?}"
    );
    let query_response = query_messages
        .iter()
        .find(|message| message["id"] == json!(8_u64))
        .expect("DOM.querySelector response");
    assert!(
        query_response.get("error").is_none(),
        "DOM.querySelector after DOMContentLoaded must not be blocked by pending load work: {query_response}"
    );
    let node_id = query_response["result"]["nodeId"]
        .as_u64()
        .expect("querySelector node id");
    assert!(node_id > 0, "querySelector should find #ready");

    release_stylesheet.notify_one();
    let load_messages = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session_id.as_str())
            && message["method"] == json!("Page.loadEventFired")
    })
    .await;
    assert!(
        load_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "deferred load completion should resume after pending stylesheet finishes"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_post_dcl_dynamic_script_completion_wakes_deferred_load() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
window.runtimeScriptOrder = [];
document.addEventListener('DOMContentLoaded', () => {
  window.runtimeScriptOrder.push('dcl');
  const script = document.createElement('script');
  script.async = false;
  script.onload = () => window.runtimeScriptOrder.push('onload');
  script.src = '/runtime-script.js';
  document.head.appendChild(script);
  window.runtimeScriptOrder.push('after-append');
});
window.addEventListener('load', () => {
  window.runtimeScriptOrder.push('window-load');
});
</script>
</head>
<body><main id="ready">ready</main></body>
</html>"#,
        )
    }
    async fn runtime_script() -> impl IntoResponse {
        sleep(Duration::from_millis(200)).await;
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
            "window.runtimeScriptOrder.push('external');",
        )
    }
    let fixture_app = Router::new()
        .route("/", get(page))
        .route("/runtime-script.js", get(runtime_script));
    let fixture_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture listener");
    let fixture_addr = fixture_listener.local_addr().expect("fixture addr");
    let fixture_server =
        tokio::spawn(async move { axum::serve(fixture_listener, fixture_app).await });
    let fixture_url = format!("http://{fixture_addr}/");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    for (id, method, params) in [
        (4_u64, "Page.enable", json!({})),
        (5_u64, "Runtime.enable", json!({})),
        (
            6_u64,
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
        ),
    ] {
        let _ = send_cdp_command(&mut socket, id, method, Some(&session.session_id), params).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": fixture_url }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    let dcl_messages = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session.session_id.as_str())
            && message["method"] == json!("Page.domContentEventFired")
    })
    .await;
    let dcl_timestamp = dcl_messages
        .iter()
        .find(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.domContentEventFired")
        })
        .and_then(|message| message["params"]["timestamp"].as_f64())
        .expect("DOMContentLoaded timestamp");

    let load_messages = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session.session_id.as_str())
            && message["method"] == json!("Page.loadEventFired")
    })
    .await;
    let load_timestamp = load_messages
        .iter()
        .find(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        })
        .and_then(|message| message["params"]["timestamp"].as_f64())
        .expect("load timestamp");
    assert!(
        load_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "deferred load completion should resume after the post-DCL dynamic script finishes"
    );
    assert!(
        load_timestamp > dcl_timestamp,
        "post-DCL dynamic script should make load timestamp later than DCL timestamp; dcl={dcl_timestamp}, load={load_timestamp}"
    );

    let evaluate = send_cdp_command(
        &mut socket,
        8,
        "Runtime.evaluate",
        Some(&session.session_id),
        json!({
            "expression": "window.runtimeScriptOrder.join(',')",
            "returnByValue": true,
        }),
    )
    .await;
    let evaluate_response = evaluate
        .iter()
        .find(|message| message["id"] == json!(8_u64))
        .expect("Runtime.evaluate response");
    assert_eq!(
        evaluate_response["result"]["result"]["value"],
        json!("dcl,after-append,external,onload,window-load")
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    fixture_server.abort();
}

#[tokio::test]
async fn websocket_cdp_runtime_evaluate_after_dcl_runs_while_deferred_load_script_is_pending() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
document.addEventListener('DOMContentLoaded', () => {
  window.afterDclScriptAppendStarted = true;
  const script = document.createElement('script');
  script.src = '/runtime-script.js';
  document.head.appendChild(script);
});
window.addEventListener('load', () => {
  window.sawWindowLoad = true;
});
</script>
</head>
<body><main id="ready">ready</main></body>
</html>"#,
        )
    }

    let script_requested = Arc::new(tokio::sync::Notify::new());
    let release_script = Arc::new(tokio::sync::Notify::new());
    let requested_for_route = Arc::clone(&script_requested);
    let release_for_route = Arc::clone(&release_script);
    let fixture_app = Router::new().route("/", get(page)).route(
        "/runtime-script.js",
        get(move || {
            let requested_for_route = Arc::clone(&requested_for_route);
            let release_for_route = Arc::clone(&release_for_route);
            async move {
                requested_for_route.notify_one();
                release_for_route.notified().await;
                (
                    [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                    "window.pendingRuntimeScriptExecuted = true;",
                )
            }
        }),
    );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "post-dcl-load-script");
    let fixture_url = format!("http://{fixture_addr}/");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    for (id, method, params) in [
        (4_u64, "Page.enable", json!({})),
        (5_u64, "Runtime.enable", json!({})),
        (
            6_u64,
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
        ),
    ] {
        let _ = send_cdp_command(&mut socket, id, method, Some(&session.session_id), params).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": fixture_url }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    // The slow script request is started from the DOMContentLoaded handler.
    // Use that request as the readiness signal instead of requiring the CDP
    // DCL event to overtake the post-DCL resource wake under full-suite load.
    timeout(Duration::from_secs(1), script_requested.notified())
        .await
        .expect("post-DCL dynamic script request should start before load");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 8_u64,
                "method": "Runtime.evaluate",
                "sessionId": session.session_id,
                "params": {
                    "expression": "JSON.stringify({afterAppend: window.afterDclScriptAppendStarted === true, scriptExecuted: window.pendingRuntimeScriptExecuted === true, loaded: window.sawWindowLoad === true})",
                    "returnByValue": true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Runtime.evaluate");
    let evaluate_messages = timeout(Duration::from_secs(1), recv_until_id(&mut socket, 8))
        .await
        .expect("Runtime.evaluate should return while the post-DCL load script is pending");
    assert!(
        !evaluate_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "Runtime.evaluate only proves non-blocking if it returns before load: {evaluate_messages:#?}"
    );
    let evaluate_response = evaluate_messages
        .iter()
        .find(|message| message["id"] == json!(8_u64))
        .expect("Runtime.evaluate response");
    assert_eq!(
        evaluate_response["result"]["result"]["value"],
        json!("{\"afterAppend\":true,\"scriptExecuted\":false,\"loaded\":false}")
    );

    release_script.notify_one();
    let load_messages = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session.session_id.as_str())
            && message["method"] == json!("Page.loadEventFired")
    })
    .await;
    assert!(
        load_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "deferred load completion should resume after the post-DCL dynamic script is released"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_defer_wait_runs_ready_tasks_while_next_defer_source_is_pending() {
    use std::sync::atomic::{AtomicU8, Ordering};

    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
globalThis.mainDeferWaitTaskOrder = ['inline'];
addEventListener('DOMContentLoaded', () => {
  mainDeferWaitTaskOrder.push(`dcl:${document.readyState}`);
  globalThis.mainDeferWaitOrderAtDcl = mainDeferWaitTaskOrder.join(',');
});
</script>
<script defer src="/first-defer.js"></script>
<script defer src="/defer.js"></script>
</head>
<body></body>
</html>"#,
        )
    }

    let completed_tasks = Arc::new(AtomicU8::new(0));
    let release_defer = Arc::new(tokio::sync::Notify::new());
    let task_ready_route = |mask| {
        let completed_tasks = Arc::clone(&completed_tasks);
        let release_defer = Arc::clone(&release_defer);
        get(move || {
            let completed_tasks = Arc::clone(&completed_tasks);
            let release_defer = Arc::clone(&release_defer);
            async move {
                if completed_tasks.fetch_or(mask, Ordering::SeqCst) | mask == 3 {
                    release_defer.notify_one();
                }
                axum::http::StatusCode::NO_CONTENT
            }
        })
    };

    let fixture_app = Router::new()
        .route("/", get(page))
        .route(
            "/first-defer.js",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                    r#"mainDeferWaitTaskOrder.push(`first:${document.readyState}`);
const recordReadyTask = name => {
  mainDeferWaitTaskOrder.push(`${name}:${document.readyState}`);
  fetch(`/${name}-ready`);
};
setTimeout(() => recordReadyTask('timer'), 0);
addEventListener('message', () => {
  recordReadyTask('message');
}, { once: true });
postMessage('between-defer-scripts', '*');"#,
                )
            }),
        )
        .route("/timer-ready", task_ready_route(1))
        .route("/message-ready", task_ready_route(2))
        .route(
            "/defer.js",
            get(move || {
                let release_defer = Arc::clone(&release_defer);
                async move {
                    // Both callbacks must run while this source is pending.
                    // A fixed delay could expire before the first script runs.
                    release_defer.notified().await;
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                        "mainDeferWaitTaskOrder.push(`second:${document.readyState}`);",
                    )
                }
            }),
        );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "defer-event-loop-order");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let _ = send_cdp_command(
        &mut socket,
        4,
        "Runtime.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let _ = send_cdp_command(
        &mut socket,
        5,
        "Page.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let _ = cdp_navigate_and_wait_for_load(
        &mut socket,
        6,
        &session.session_id,
        &format!("http://{fixture_addr}/"),
    )
    .await;

    let order = cdp_runtime_evaluate_string(
        &mut socket,
        &session.session_id,
        7,
        "mainDeferWaitOrderAtDcl",
    )
    .await;
    let events = order.split(',').collect::<Vec<_>>();
    let position = |event| {
        events
            .iter()
            .position(|candidate| candidate.starts_with(event))
            .unwrap_or_else(|| panic!("missing {event:?} in event order {events:?}"))
    };
    assert!(
        position("first") < position("timer") && position("first") < position("message"),
        "the first defer script must schedule both tasks before they run: {events:?}"
    );
    assert!(
        position("timer") < position("second"),
        "the timer task should run while the second defer source is pending: {events:?}"
    );
    assert!(
        position("message") < position("second"),
        "the posted-message task should run while the second defer source is pending: {events:?}"
    );
    assert!(
        position("second") < position("dcl"),
        "the second defer script must still execute before DOMContentLoaded: {events:?}"
    );
    for event in ["first", "timer", "message", "second", "dcl"] {
        assert_eq!(
            events[position(event)],
            format!("{event}:interactive"),
            "post-parse callbacks must observe the committed interactive transition: {events:?}"
        );
    }

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_defer_wait_runs_worker_message_arriving_after_lifecycle_parks() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
globalThis.lateWorkerDeferOrder = ['inline'];
globalThis.lateWorker = new Worker('/worker.js');
lateWorker.addEventListener('message', () => {
  lateWorkerDeferOrder.push(`worker:${document.readyState}`);
  fetch('/release');
}, { once: true });
addEventListener('DOMContentLoaded', () => {
  lateWorkerDeferOrder.push(`dcl:${document.readyState}`);
  globalThis.lateWorkerDeferOrderAtDcl = lateWorkerDeferOrder.join(',');
});
</script>
<script defer src="/defer.js"></script>
</head>
<body></body>
</html>"#,
        )
    }

    async fn delayed_worker_script() -> impl IntoResponse {
        sleep(Duration::from_millis(80)).await;
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
            "postMessage('release-defer');",
        )
    }

    let release_defer = Arc::new(tokio::sync::Notify::new());
    let release_for_script = Arc::clone(&release_defer);
    let release_from_page = Arc::clone(&release_defer);
    let fixture_app = Router::new()
        .route("/", get(page))
        .route("/worker.js", get(delayed_worker_script))
        .route(
            "/defer.js",
            get(move || {
                let release_for_script = Arc::clone(&release_for_script);
                async move {
                    release_for_script.notified().await;
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                        "lateWorkerDeferOrder.push(`defer:${document.readyState}`);",
                    )
                }
            }),
        )
        .route(
            "/release",
            get(move || {
                let release_from_page = Arc::clone(&release_from_page);
                async move {
                    release_from_page.notify_one();
                    "released"
                }
            }),
        );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "late-worker-defer-event-loop-order");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let _ = send_cdp_command(
        &mut socket,
        4,
        "Runtime.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let _ = send_cdp_command(
        &mut socket,
        5,
        "Page.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    timeout(
        Duration::from_secs(5),
        cdp_navigate_and_wait_for_load(
            &mut socket,
            6,
            &session.session_id,
            &format!("http://{fixture_addr}/"),
        ),
    )
    .await
    .expect("late Worker message should release the deferred script and allow load");

    let order = cdp_runtime_evaluate_string(
        &mut socket,
        &session.session_id,
        7,
        "lateWorkerDeferOrderAtDcl",
    )
    .await;
    assert_eq!(
        order, "inline,worker:interactive,defer:interactive,dcl:interactive",
        "a Worker task arriving after the lifecycle wait parks must run before the defer source can finish"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_defer_wait_runs_indexeddb_task_started_by_late_timer() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
globalThis.lateIndexedDbDeferOrder = ['inline'];
setTimeout(() => {
  lateIndexedDbDeferOrder.push(`timer:${document.readyState}`);
  const request = indexedDB.open('late-indexeddb-during-defer');
  request.addEventListener('success', () => {
    lateIndexedDbDeferOrder.push(`idb:${document.readyState}`);
    fetch('/release');
  }, { once: true });
}, 80);
addEventListener('DOMContentLoaded', () => {
  lateIndexedDbDeferOrder.push(`dcl:${document.readyState}`);
  globalThis.lateIndexedDbDeferOrderAtDcl = lateIndexedDbDeferOrder.join(',');
});
</script>
<script defer src="/defer.js"></script>
</head>
<body></body>
</html>"#,
        )
    }

    let release_defer = Arc::new(tokio::sync::Notify::new());
    let release_for_script = Arc::clone(&release_defer);
    let release_from_page = Arc::clone(&release_defer);
    let fixture_app = Router::new()
        .route("/", get(page))
        .route(
            "/defer.js",
            get(move || {
                let release_for_script = Arc::clone(&release_for_script);
                async move {
                    release_for_script.notified().await;
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                        "lateIndexedDbDeferOrder.push(`defer:${document.readyState}`);",
                    )
                }
            }),
        )
        .route(
            "/release",
            get(move || {
                let release_from_page = Arc::clone(&release_from_page);
                async move {
                    release_from_page.notify_one();
                    "released"
                }
            }),
        );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "late-indexeddb-defer-event-loop-order");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    let _ = send_cdp_command(
        &mut socket,
        4,
        "Runtime.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    let _ = send_cdp_command(
        &mut socket,
        5,
        "Page.enable",
        Some(&session.session_id),
        json!({}),
    )
    .await;
    timeout(
        Duration::from_secs(5),
        cdp_navigate_and_wait_for_load(
            &mut socket,
            6,
            &session.session_id,
            &format!("http://{fixture_addr}/"),
        ),
    )
    .await
    .expect("late IndexedDB task should release the deferred script and allow load");

    let order = cdp_runtime_evaluate_string(
        &mut socket,
        &session.session_id,
        7,
        "lateIndexedDbDeferOrderAtDcl",
    )
    .await;
    assert_eq!(
        order, "inline,timer:interactive,idb:interactive,defer:interactive,dcl:interactive",
        "an IndexedDB task started after the lifecycle wait parks must run before the defer source can finish"
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_external_writer_with_two_document_writes_reaches_defer_and_dcl() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
globalThis.documentWriteOrder = ['head'];
document.addEventListener('DOMContentLoaded', () => documentWriteOrder.push('dcl'));
</script>
<script src="/writer.js"></script>
<script>documentWriteOrder.push('tail');</script>
<script defer src="/defer.js"></script>
<script>documentWriteOrder.push('after-defer');</script>
</head>
<body><main id="ready">ready</main></body>
</html>"#,
        )
    }

    async fn writer() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
            r#"documentWriteOrder.push('writer-start');
document.write('<script src="/first.js"></' + 'script>');
document.write('<script src="/second.js"></' + 'script>');
documentWriteOrder.push('writer-end');"#,
        )
    }

    async fn first() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
            "documentWriteOrder.push('first');",
        )
    }

    async fn second() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
            "documentWriteOrder.push('second');",
        )
    }

    let defer_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let defer_requests_for_route = Arc::clone(&defer_requests);
    let fixture_app = Router::new()
        .route("/", get(page))
        .route("/writer.js", get(writer))
        .route("/first.js", get(first))
        .route("/second.js", get(second))
        .route(
            "/defer.js",
            get(move || {
                let defer_requests_for_route = Arc::clone(&defer_requests_for_route);
                async move {
                    defer_requests_for_route.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                        "documentWriteOrder.push('defer');",
                    )
                }
            }),
        );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "external-writer-two-document-writes");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    for (id, method, params) in [
        (4_u64, "Runtime.enable", json!({})),
        (5_u64, "Page.enable", json!({})),
        (
            6_u64,
            "Page.setLifecycleEventsEnabled",
            json!({ "enabled": true }),
        ),
    ] {
        let _ = send_cdp_command(&mut socket, id, method, Some(&session.session_id), params).await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": format!("http://{fixture_addr}/") }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    let dcl_messages = timeout(
        Duration::from_secs(3),
        recv_until_match(&mut socket, |message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.lifecycleEvent")
                && message["params"]["name"] == json!("DOMContentLoaded")
        }),
    )
    .await
    .expect("nested written scripts must not strand the main parser before DCL");
    let loader_id = dcl_messages
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .and_then(|message| message["result"]["loaderId"].as_str())
        .expect("Page.navigate should return the committed loaderId");
    assert!(
        dcl_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.lifecycleEvent")
                && message["params"]["name"] == json!("DOMContentLoaded")
                && message["params"]["loaderId"].as_str() == Some(loader_id)
        }),
        "DCL must belong to the exact navigation loader: {dcl_messages:#?}"
    );
    assert_eq!(
        defer_requests.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the parser-deferred source must join the document preload and execute before DCL"
    );

    let evaluate_messages = send_cdp_command(
        &mut socket,
        8,
        "Runtime.evaluate",
        Some(&session.session_id),
        json!({
            "expression": "JSON.stringify(documentWriteOrder)",
            "returnByValue": true
        }),
    )
    .await;
    let response = evaluate_messages
        .iter()
        .find(|message| message["id"] == json!(8_u64))
        .expect("Runtime.evaluate response");
    assert_eq!(
        response["result"]["result"]["value"],
        json!(
            "[\"head\",\"writer-start\",\"writer-end\",\"first\",\"second\",\"tail\",\"after-defer\",\"defer\",\"dcl\"]"
        )
    );

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}

#[tokio::test]
async fn websocket_cdp_runtime_evaluate_runs_while_parser_defer_source_is_blocked() {
    async fn page() -> impl IntoResponse {
        (
            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
            r#"<!doctype html>
<html>
<head>
<script>
globalThis.blockedDeferProtocolMarker = 'committed-source';
document.addEventListener('readystatechange', () => {
    if (document.readyState === 'interactive') {
        void fetch('/parser-interactive');
    }
});
</script>
<script defer src="/blocked-defer.js"></script>
</head>
<body><main id="ready">ready</main></body>
</html>"#,
        )
    }

    let defer_requested = Arc::new(tokio::sync::Notify::new());
    let parser_interactive = Arc::new(tokio::sync::Notify::new());
    let release_defer = Arc::new(tokio::sync::Notify::new());
    let requested_for_route = Arc::clone(&defer_requested);
    let interactive_for_route = Arc::clone(&parser_interactive);
    let release_for_route = Arc::clone(&release_defer);
    let fixture_app = Router::new()
        .route("/", get(page))
        .route(
            "/blocked-defer.js",
            get(move || {
                let requested_for_route = Arc::clone(&requested_for_route);
                let release_for_route = Arc::clone(&release_for_route);
                async move {
                    requested_for_route.notify_one();
                    release_for_route.notified().await;
                    (
                        [(axum::http::header::CONTENT_TYPE.as_str(), "text/javascript")],
                        "globalThis.blockedDeferExecuted = true;",
                    )
                }
            }),
        )
        .route(
            "/parser-interactive",
            get(move || {
                let interactive_for_route = Arc::clone(&interactive_for_route);
                async move {
                    interactive_for_route.notify_one();
                    ""
                }
            }),
        );
    let (fixture_addr, fixture_server) =
        spawn_dedicated_fixture_server(fixture_app, "blocked-defer-protocol-command");

    let (cdp_addr, protocol_server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(
        discover_browser_websocket_url(cdp_addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .expect("connect to cdp websocket");

    let browser_context_id = cdp_create_browser_context(&mut socket, 1).await;
    let session = cdp_create_attached_target(&mut socket, 2, &browser_context_id).await;
    for (id, method) in [(4_u64, "Runtime.enable"), (5_u64, "Page.enable")] {
        let _ = send_cdp_command(
            &mut socket,
            id,
            method,
            Some(&session.session_id),
            json!({}),
        )
        .await;
    }

    socket
        .send(WsMessage::Text(
            json!({
                "id": 6_u64,
                "method": "Page.navigate",
                "sessionId": session.session_id,
                "params": { "url": format!("http://{fixture_addr}/") }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Page.navigate");
    timeout(Duration::from_secs(1), defer_requested.notified())
        .await
        .expect("parser-deferred source request should start");
    timeout(Duration::from_secs(1), parser_interactive.notified())
        .await
        .expect("parser should reach interactive while the deferred source remains blocked");

    socket
        .send(WsMessage::Text(
            json!({
                "id": 7_u64,
                "method": "Runtime.evaluate",
                "sessionId": session.session_id,
                "params": {
                    "expression": "JSON.stringify({ marker: globalThis.blockedDeferProtocolMarker, ready: document.readyState, deferExecuted: globalThis.blockedDeferExecuted === true })",
                    "returnByValue": true
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .expect("send Runtime.evaluate while parser-deferred source is blocked");
    let evaluate_messages = timeout(Duration::from_secs(1), recv_until_id(&mut socket, 7))
        .await
        .expect("Runtime.evaluate must not wait for the blocked parser-deferred source");
    assert!(
        !evaluate_messages.iter().any(|message| {
            message["sessionId"].as_str() == Some(session.session_id.as_str())
                && message["method"] == json!("Page.loadEventFired")
        }),
        "Runtime.evaluate only proves command independence if it returns before load: {evaluate_messages:#?}"
    );
    let response = evaluate_messages
        .iter()
        .find(|message| message["id"] == json!(7_u64))
        .expect("Runtime.evaluate response");
    assert_eq!(
        response["result"]["result"]["value"],
        json!(
            "{\"marker\":\"committed-source\",\"ready\":\"interactive\",\"deferExecuted\":false}"
        )
    );

    release_defer.notify_one();
    let _ = recv_until_match(&mut socket, |message| {
        message["sessionId"].as_str() == Some(session.session_id.as_str())
            && message["method"] == json!("Page.loadEventFired")
    })
    .await;

    let _ = socket.close(None).await;
    abort_test_cdp_server(protocol_server).await;
    drop(fixture_server);
}
