use super::*;

#[tokio::test]
async fn websocket_cdp_restored_service_worker_child_script_does_not_publish_snapshot_cookies() {
    let profile = TempDir::new("service-worker-child-script-profile");
    let paths = BrowserProfilePaths::new(&profile.path);
    let network_requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fixture = Router::new()
        .route(
            "/install",
            get(|| async { axum::response::Html("<p>install</p>") }),
        )
        .route(
            "/parent",
            get(|| async { axum::response::Html("<iframe id='child' src='/child'></iframe>") }),
        )
        .route(
            "/child",
            get(|| async { axum::response::Html("<script src='/app.js'></script>") }),
        )
        .route(
            "/worker.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    r#"
            self.addEventListener('install', e => e.waitUntil(self.skipWaiting()));
            self.addEventListener('activate', e => e.waitUntil(self.clients.claim()));
            self.addEventListener('fetch', e => {
                if (new URL(e.request.url).pathname === '/app.js') {
                    e.respondWith(new Response('globalThis.fromServiceWorker = true;',
                        {headers: {'Content-Type': 'text/javascript'}}));
                }
            });
        "#,
                )
            }),
        )
        .route(
            "/app.js",
            get({
                let count = Arc::clone(&network_requests);
                move || {
                    let count = Arc::clone(&count);
                    async move {
                        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        (
                            [(header::CONTENT_TYPE, "text/javascript")],
                            "globalThis.fromServiceWorker = false;",
                        )
                    }
                }
            }),
        );
    let (fixture_addr, _fixture) =
        spawn_dedicated_fixture_server(fixture, "child-script-worker-cookie");
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_profiled_test_protocol_server(profile.path.clone()).await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let session = cdp_create_attached_target(&mut socket, 2, "BID-default").await;
    for (id, method, params) in [
        (4, "Page.enable", json!({})),
        (5, "Network.enable", json!({})),
        (6, "Runtime.enable", json!({})),
        (
            7,
            "Network.setCookie",
            json!({"name": "fixture", "value": "one", "url": base}),
        ),
    ] {
        send_cdp_command(&mut socket, id, method, Some(&session.session_id), params).await;
    }
    let mut install = send_cdp_command(
        &mut socket,
        8,
        "Page.navigate",
        Some(&session.session_id),
        json!({"url": format!("{base}/install")}),
    )
    .await;
    if !install.iter().any(|m| m["method"] == "Page.loadEventFired") {
        install
            .extend(recv_until_match(&mut socket, |m| m["method"] == "Page.loadEventFired").await);
    }
    let registered = send_cdp_command(&mut socket, 9, "Runtime.evaluate", Some(&session.session_id), json!({
        "expression": r#"(async () => {
            await navigator.serviceWorker.register('/worker.js');
            await navigator.serviceWorker.ready;
            if (!navigator.serviceWorker.controller) {
                await new Promise(resolve => navigator.serviceWorker.addEventListener('controllerchange', resolve, {once: true}));
            }
            return navigator.serviceWorker.controller.scriptURL;
        })()"#,
        "awaitPromise": true, "returnByValue": true,
    })).await;
    let response = registered.iter().find(|m| m["id"] == 9).unwrap();
    assert!(
        response["result"]["exceptionDetails"].is_null(),
        "{response}"
    );
    assert_eq!(
        response["result"]["result"]["value"],
        format!("{base}/worker.js")
    );
    send_cdp_command(&mut socket, 42, "Browser.close", None, json!({})).await;
    timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    wait_for_profile_lock_release(&paths).await;
    let (addr, server) = spawn_profiled_test_protocol_server(profile.path.clone()).await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let session = cdp_create_attached_target(&mut socket, 2, "BID-default").await;
    for (id, method) in [
        (4, "Page.enable"),
        (5, "Network.enable"),
        (6, "Runtime.enable"),
    ] {
        send_cdp_command(
            &mut socket,
            id,
            method,
            Some(&session.session_id),
            json!({}),
        )
        .await;
    }

    let mut messages = send_cdp_command(
        &mut socket,
        10,
        "Page.navigate",
        Some(&session.session_id),
        json!({"url": format!("{base}/parent")}),
    )
    .await;
    if !messages
        .iter()
        .any(|m| m["method"] == "Page.loadEventFired")
    {
        messages
            .extend(recv_until_match(&mut socket, |m| m["method"] == "Page.loadEventFired").await);
    }
    messages.extend(
        send_cdp_command(
            &mut socket,
            11,
            "Runtime.evaluate",
            Some(&session.session_id),
            json!({
                "expression": "String(child.contentWindow.fromServiceWorker)",
            }),
        )
        .await,
    );
    assert_eq!(
        messages.iter().find(|m| m["id"] == 11).unwrap()["result"]["result"]["value"],
        "true"
    );
    assert_eq!(
        network_requests.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    messages.extend(send_cdp_command(&mut socket, 12, "Browser.getVersion", None, json!({})).await);
    let starts = messages
        .iter()
        .filter(|m| {
            m["method"] == "Network.requestWillBeSent"
                && m["params"]["request"]["url"] == format!("{base}/app.js")
        })
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 1);
    assert!(
        starts[0]["params"]["request"]["headers"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.eq_ignore_ascii_case("cookie"))
    );
    assert!(starts[0]["params"].get("cookieAccessReport").is_none());
    let request_id = &starts[0]["params"]["requestId"];
    assert!(
        !messages
            .iter()
            .any(|m| m["method"] == "Network.requestWillBeSentExtraInfo"
                && &m["params"]["requestId"] == request_id)
    );
    let _ = socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_cdp_service_worker_ready_across_pages_and_cold_fulfillment() {
    let profile = TempDir::new("service-worker-ready-and-fulfill");
    let paths = BrowserProfilePaths::new(&profile.path);
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/page",
                get(|| async { axum::response::Html("<p>register</p>") }),
            )
            // No clients.claim() and no fetch handler. Observing an active
            // registration and controlling the current page are independent.
            .route(
                "/sw.js",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/javascript")],
                        "self.oninstall = () => {};",
                    )
                }),
            ),
        "ready-and-fulfill",
    );
    let base = format!("http://{fixture_addr}");
    let page = format!("{base}/page");
    let script = format!("{base}/sw.js");
    let (addr, server) = spawn_profiled_test_protocol_server(profile.path.clone()).await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let observer = cdp_create_default_session_and_navigate(&mut socket, &page).await;
    let installer = cdp_create_default_session_and_navigate(&mut socket, &page).await;
    assert_eq!(
        cdp_runtime_evaluate_string(
            &mut socket,
            &observer,
            6,
            r#"
        navigator.serviceWorker.ready.then(r => { window.seen = r.active.scriptURL });
        window.seen = "pending"
    "#
        )
        .await,
        "pending"
    );
    let registered = send_cdp_command(&mut socket, 7, "Runtime.evaluate", Some(&installer), json!({
        "expression": "navigator.serviceWorker.register('/sw.js').then(() => navigator.serviceWorker.ready).then(r => r.active.scriptURL)",
        "awaitPromise": true, "returnByValue": true,
    })).await;
    let response = registered.iter().find(|m| m["id"] == 7).unwrap();
    assert_eq!(response["result"]["result"]["value"], script, "{response}");
    wait_for_cdp_runtime_string(&mut socket, &observer, 8, "window.seen", &script).await;
    assert_eq!(
        cdp_runtime_evaluate_string(
            &mut socket,
            &observer,
            9,
            "String(navigator.serviceWorker.controller)"
        )
        .await,
        "null"
    );
    send_cdp_command(&mut socket, 10, "Browser.close", None, json!({})).await;
    timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
    drop(socket);
    wait_for_profile_lock_release(&paths).await;

    // The first HTTP navigation after reopening is fulfilled at Request,
    // before the network loader has a chance to consult the registration.
    let (addr, server) = spawn_profiled_test_protocol_server(profile.path.clone()).await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let target = cdp_create_attached_target(&mut socket, 1, "BID-default").await;
    let session = Some(target.session_id.as_str());
    send_cdp_command(&mut socket, 3, "Page.enable", session, json!({})).await;
    send_cdp_command(
        &mut socket,
        4,
        "Fetch.enable",
        session,
        json!({
            "patterns": [{"resourceType": "Document", "requestStage": "Request"}]
        }),
    )
    .await;
    send_cdp_command_without_wait(
        &mut socket,
        5,
        "Page.navigate",
        session,
        json!({"url": page}),
    )
    .await;
    let paused = recv_until_match(&mut socket, |m| m["method"] == "Fetch.requestPaused").await;
    let request = &paused.last().unwrap()["params"];
    assert_eq!(request["request"]["url"], page);
    let html = "<!doctype html><script>window.atStart = navigator.serviceWorker.controller?.scriptURL || 'missing'</script>";
    send_cdp_command_without_wait(
        &mut socket,
        6,
        "Fetch.fulfillRequest",
        session,
        json!({
            "requestId": request["requestId"], "responseCode": 200,
            "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
            "body": BASE64_STANDARD.encode(html),
        }),
    )
    .await;
    let (mut fulfilled, mut loaded) = (false, false);
    recv_until_match(&mut socket, |m| {
        if m["id"] == 6 {
            assert!(m["error"].is_null(), "{m}");
            fulfilled = true;
        }
        loaded |= m["method"] == "Page.loadEventFired" && m["sessionId"] == target.session_id;
        fulfilled && loaded
    })
    .await;
    assert_eq!(
        cdp_runtime_evaluate_string(&mut socket, &target.session_id, 7, "window.atStart").await,
        script
    );
    send_cdp_command(&mut socket, 8, "Browser.close", None, json!({})).await;
    timeout(Duration::from_secs(10), server)
        .await
        .unwrap()
        .unwrap();
}

type WorkerSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct ControlledPage {
    socket: WorkerSocket,
    page: String,
    worker: String,
    target: String,
    base: String,
    server: tokio::task::JoinHandle<()>,
    _profile: TempDir,
    _fixture: DedicatedFixtureServer,
}

impl ControlledPage {
    fn auto_attach_params() -> serde_json::Value {
        json!({
            "autoAttach": true, "flatten": true, "waitForDebuggerOnStart": false,
            "filter": [{"type":"service_worker"}, {"exclude":true}]
        })
    }

    async fn open() -> Self {
        let profile = TempDir::new("sw-auto-attach");
        let (addr, fixture) = spawn_dedicated_fixture_server(
            Router::new()
                .route(
                    "/app/page",
                    get(|| async { axum::response::Html("<p>app</p>") }),
                )
                .route(
                    "/outside",
                    get(|| async { axum::response::Html("<p>outside</p>") }),
                )
                .route("/data", get(|| async { "from worker" }))
                .route(
                    "/app/sw.js",
                    get(|| async {
                        (
                            [(header::CONTENT_TYPE, "text/javascript")],
                            r#"
                        self.onfetch = event => {
                            const url = new URL(event.request.url);
                            if (url.pathname === '/app/trigger') {
                                url.pathname = '/data';
                                event.respondWith(fetch(url.href));
                            }
                        };
                    "#,
                        )
                    }),
                ),
            "sw-auto-attach",
        );
        let base = format!("http://{addr}");
        let url = format!("{base}/app/page");
        let (addr, server) = spawn_profiled_test_protocol_server(profile.path.clone()).await;
        let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
            .await
            .unwrap();
        let installer = cdp_create_default_session_and_navigate(&mut socket, &url).await;
        let installed = send_cdp_command(&mut socket, 6, "Runtime.evaluate", Some(&installer), json!({
            "expression": "navigator.serviceWorker.register('/app/sw.js').then(() => navigator.serviceWorker.ready).then(r => r.active.scriptURL)",
            "awaitPromise": true, "returnByValue": true,
        })).await;
        assert_eq!(
            installed.last().unwrap()["result"]["result"]["value"],
            format!("{base}/app/sw.js"),
            "{installed:?}"
        );

        // The worker predates the page. The blank page has no matching origin.
        let page = cdp_create_attached_target(&mut socket, 7, "BID-default")
            .await
            .session_id;
        let blank = send_cdp_command(
            &mut socket,
            9,
            "Target.setAutoAttach",
            Some(&page),
            Self::auto_attach_params(),
        )
        .await;
        assert_eq!(blank.last().unwrap()["result"], json!({}), "{blank:?}");
        assert!(
            !blank
                .iter()
                .any(|m| m["method"] == "Target.attachedToTarget")
        );
        let loaded = cdp_navigate_and_wait_for_load(&mut socket, 10, &page, &url).await;
        let workers: Vec<_> = loaded
            .iter()
            .filter(|m| {
                m["sessionId"] == page
                    && m["method"] == "Target.attachedToTarget"
                    && m["params"]["targetInfo"]["type"] == "service_worker"
            })
            .collect();
        assert_eq!(workers.len(), 1, "{loaded:?}");
        let params = &workers[0]["params"];
        let worker = params["sessionId"].as_str().unwrap().to_owned();
        let target = params["targetInfo"]["targetId"]
            .as_str()
            .unwrap()
            .to_owned();
        Self {
            socket,
            page,
            worker,
            target,
            base,
            server,
            _profile: profile,
            _fixture: fixture,
        }
    }

    async fn fetch(&mut self, id: u64, query: &str) {
        send_cdp_command_without_wait(
            &mut self.socket,
            id,
            "Runtime.evaluate",
            Some(&self.page),
            json!({
                "expression": format!("fetch('/app/trigger?{query}').then(r => r.text())"),
                "awaitPromise": true, "returnByValue": true,
            }),
        )
        .await;
    }

    async fn close(mut self) {
        let _ = self.socket.close(None).await;
        abort_test_cdp_server(self.server).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_service_worker_network_subscription_follows_page_origin() {
    let mut tab = ControlledPage::open().await;
    send_cdp_command(
        &mut tab.socket,
        11,
        "Network.enable",
        Some(&tab.worker),
        json!({}),
    )
    .await;
    tab.fetch(12, "enabled").await;
    let sent = recv_until_id(&mut tab.socket, 12).await;
    assert_eq!(
        sent.last().unwrap()["result"]["result"]["value"],
        "from worker",
        "{sent:?}"
    );
    // Match the worker's outgoing URL, not the diagnostic for the intercepted fetch event.
    let url = format!("{}/data?enabled", tab.base);
    let request = sent
        .iter()
        .find(|m| {
            m["sessionId"] == tab.worker
                && m["method"] == "Network.requestWillBeSent"
                && m["params"]["request"]["url"] == url
        })
        .unwrap_or_else(|| panic!("no worker request: {sent:?}"));
    let id = request["params"]["requestId"].as_str().unwrap();
    for method in ["Network.responseReceived", "Network.loadingFinished"] {
        assert!(
            sent.iter().any(|m| m["sessionId"] == tab.worker
                && m["method"] == method
                && m["params"]["requestId"] == id),
            "{method}: {sent:?}"
        );
    }
    send_cdp_command(
        &mut tab.socket,
        13,
        "Network.disable",
        Some(&tab.worker),
        json!({}),
    )
    .await;
    tab.fetch(14, "disabled").await;
    let silent = recv_until_id(&mut tab.socket, 14).await;
    assert_eq!(
        silent.last().unwrap()["result"]["result"]["value"],
        "from worker",
        "{silent:?}"
    );
    assert!(
        !silent.iter().any(|m| m["sessionId"] == tab.worker
            && m["method"]
                .as_str()
                .is_some_and(|s| s.starts_with("Network."))),
        "{silent:?}"
    );

    // A different document outside /app/ loses its controller, but still
    // debugs registrations of this origin through the existing attachment.
    let same_origin = cdp_navigate_and_wait_for_load(
        &mut tab.socket,
        15,
        &tab.page,
        &format!("{}/outside", tab.base),
    )
    .await;
    assert!(
        !same_origin.iter().any(|m| m["sessionId"] == tab.page
            && (m["method"] == "Target.detachedFromTarget"
                || m["method"] == "Target.attachedToTarget")),
        "{same_origin:?}"
    );
    let controller = send_cdp_command(
        &mut tab.socket,
        16,
        "Runtime.evaluate",
        Some(&tab.page),
        json!({"expression":"navigator.serviceWorker.controller === null", "returnByValue": true}),
    )
    .await;
    assert_eq!(
        controller.last().unwrap()["result"]["result"]["value"],
        true,
        "{controller:?}"
    );
    let enabled = send_cdp_command(
        &mut tab.socket,
        17,
        "Network.enable",
        Some(&tab.worker),
        json!({}),
    )
    .await;
    assert_eq!(enabled.last().unwrap()["result"], json!({}), "{enabled:?}");

    let left = cdp_navigate_and_wait_for_load(
        &mut tab.socket,
        18,
        &tab.page,
        "data:text/html,<p>another origin</p>",
    )
    .await;
    assert!(
        left.iter().any(|m| m["sessionId"] == tab.page
            && m["method"] == "Target.detachedFromTarget"
            && m["params"]["sessionId"] == tab.worker),
        "{left:?}"
    );
    // The initial sweep on a sibling path must find the same registration,
    // even when auto-attach was off at commit time.
    let sibling = cdp_create_attached_target(&mut tab.socket, 19, "BID-default")
        .await
        .session_id;
    cdp_navigate_and_wait_for_load(
        &mut tab.socket,
        21,
        &sibling,
        &format!("{}/outside", tab.base),
    )
    .await;
    for (id, count) in [(22, 1), (23, 0)] {
        let messages = send_cdp_command(
            &mut tab.socket,
            id,
            "Target.setAutoAttach",
            Some(&sibling),
            ControlledPage::auto_attach_params(),
        )
        .await;
        assert_eq!(
            messages.last().unwrap()["result"],
            json!({}),
            "{messages:?}"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m["sessionId"] == sibling
                    && m["method"] == "Target.attachedToTarget"
                    && m["params"]["targetInfo"]["targetId"] == tab.target)
                .count(),
            count,
            "{messages:?}"
        );
    }
    tab.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_service_worker_keeps_interception_across_same_document_history_changes() {
    let mut tab = ControlledPage::open().await;
    for (id, method, params) in [
        (11, "Network.enable", json!({})),
        (
            12,
            "Fetch.enable",
            json!({"patterns": [{"urlPattern":"*/data?*"}]}),
        ),
    ] {
        let reply = send_cdp_command(&mut tab.socket, id, method, Some(&tab.worker), params).await;
        assert_eq!(reply.last().unwrap()["result"], json!({}), "{reply:?}");
    }

    for (id, action) in [(13, "pushState"), (16, "replaceState")] {
        let address = format!("/outside?{action}");
        let changed = send_cdp_command(
            &mut tab.socket,
            id,
            "Runtime.evaluate",
            Some(&tab.page),
            json!({"expression": format!(
                "history.{action}(null, '', '{address}'); location.pathname + location.search"
            )}),
        )
        .await;
        assert_eq!(
            changed.last().unwrap()["result"]["result"]["value"],
            address
        );
        assert!(
            !changed
                .iter()
                .any(|m| m["method"] == "Target.detachedFromTarget"
                    && m["params"]["sessionId"] == tab.worker),
            "{changed:?}"
        );

        tab.fetch(id + 1, action).await;
        let mut events = recv_until_match(&mut tab.socket, |m| {
            m["method"] == "Fetch.requestPaused" || m["id"] == id + 1
        })
        .await;
        let paused = events.last().unwrap();
        let url = format!("{}/data?{action}", tab.base);
        assert_eq!(paused["sessionId"], tab.worker, "{events:?}");
        assert_eq!(paused["params"]["request"]["url"], url, "{events:?}");
        send_cdp_command_without_wait(
            &mut tab.socket,
            id + 2,
            "Fetch.continueRequest",
            Some(&tab.worker),
            json!({"requestId": paused["params"]["requestId"]}),
        )
        .await;
        events.extend(recv_until_id(&mut tab.socket, id + 1).await);
        assert_eq!(
            events.last().unwrap()["result"]["result"]["value"],
            "from worker",
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|m| m["method"] == "Network.requestWillBeSent"
                    && m["sessionId"] == tab.worker
                    && m["params"]["request"]["url"] == url),
            "{events:?}"
        );
    }
    tab.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_service_worker_detach_releases_only_its_own_interceptor() {
    let mut tab = ControlledPage::open().await;
    let attach = send_cdp_command(
        &mut tab.socket,
        11,
        "Target.attachToTarget",
        None,
        json!({"targetId": tab.target, "flatten": true}),
    )
    .await;
    let other = attach.last().unwrap()["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    for (id, session, pattern) in [
        (12, &tab.worker, "*/data?first"),
        (13, &other, "*/data?other"),
    ] {
        let reply = send_cdp_command(
            &mut tab.socket,
            id,
            "Fetch.enable",
            Some(session),
            json!({"patterns": [{"urlPattern": pattern}]}),
        )
        .await;
        assert_eq!(reply.last().unwrap()["result"], json!({}), "{reply:?}");
    }
    tab.fetch(14, "first").await;
    recv_until_match(&mut tab.socket, |m| {
        m["method"] == "Fetch.requestPaused" && m["sessionId"] == tab.worker
    })
    .await;
    send_cdp_command_without_wait(
        &mut tab.socket,
        15,
        "Target.setAutoAttach",
        Some(&tab.page),
        json!({"autoAttach": false, "flatten": true, "waitForDebuggerOnStart": false}),
    )
    .await;
    let (mut finished, mut detached) = (false, false);
    recv_until_match(&mut tab.socket, |m| {
        if m["id"] == 14 {
            assert_eq!(m["result"]["result"]["value"], "from worker", "{m}");
            finished = true;
        }
        if m["id"] == 15 {
            assert_eq!(m["result"], json!({}), "{m}");
            detached = true;
        }
        finished && detached
    })
    .await;
    tab.fetch(16, "first").await;
    let sent = recv_until_id(&mut tab.socket, 16).await;
    assert_eq!(
        sent.last().unwrap()["result"]["result"]["value"],
        "from worker",
        "{sent:?}"
    );
    assert!(!sent.iter().any(|m| m["method"] == "Fetch.requestPaused"));
    tab.fetch(17, "other").await;
    let pause = recv_until_match(&mut tab.socket, |m| m["method"] == "Fetch.requestPaused").await;
    let paused = pause.last().unwrap();
    assert_eq!(paused["sessionId"], other);
    send_cdp_command_without_wait(
        &mut tab.socket,
        18,
        "Fetch.continueRequest",
        Some(&other),
        json!({"requestId": paused["params"]["requestId"]}),
    )
    .await;
    let sent = recv_until_id(&mut tab.socket, 17).await;
    assert_eq!(
        sent.last().unwrap()["result"]["result"]["value"],
        "from worker",
        "{sent:?}"
    );
    tab.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_service_worker_stop_retires_requests_and_preserves_sessions() {
    let mut tab = ControlledPage::open().await;
    for (id, session, method, params) in [
        (11, &tab.page, "ServiceWorker.enable", json!({})),
        (12, &tab.worker, "Network.enable", json!({})),
        (
            13,
            &tab.worker,
            "Fetch.enable",
            json!({"patterns": [
                {"urlPattern": "*/data?request"},
                {"urlPattern": "*/data?response", "requestStage": "Response"},
                {"urlPattern": "*/data?restart"}
            ]}),
        ),
    ] {
        let reply = send_cdp_command(&mut tab.socket, id, method, Some(session), params).await;
        assert_eq!(reply.last().unwrap()["result"], json!({}), "{reply:?}");
    }
    for (id, query) in [(14, "request"), (17, "response"), (20, "restart")] {
        tab.fetch(id, query).await;
        let mut events = recv_until_match(&mut tab.socket, |m| {
            m["method"] == "Fetch.requestPaused" || m["id"] == id
        })
        .await;
        let paused = events.last().unwrap();
        assert_eq!(paused["sessionId"], tab.worker, "{events:?}");
        assert_eq!(
            paused["params"]["request"]["url"],
            format!("{}/data?{query}", tab.base)
        );
        assert_eq!(
            paused["params"]["responseStatusCode"] == 200,
            query == "response"
        );
        let request = json!({"requestId": paused["params"]["requestId"]});
        let network_id = paused["params"]["networkId"].as_str().unwrap().to_owned();

        if query == "restart" {
            send_cdp_command_without_wait(
                &mut tab.socket,
                id + 1,
                "Fetch.continueRequest",
                Some(&tab.worker),
                request,
            )
            .await;
            events.extend(recv_until_id(&mut tab.socket, id).await);
            assert_eq!(
                events.last().unwrap()["result"]["result"]["value"],
                "from worker",
                "{events:?}"
            );
            assert!(
                events.iter().any(|m| m["sessionId"] == tab.worker
                    && m["method"] == "Network.loadingFinished"
                    && m["params"]["requestId"] == network_id),
                "{events:?}"
            );
            break;
        }

        send_cdp_command_without_wait(
            &mut tab.socket,
            id + 1,
            "ServiceWorker.stopAllWorkers",
            Some(&tab.page),
            json!({}),
        )
        .await;
        let (mut stopped, mut acknowledged) = (false, false);
        events.extend(
            recv_until_match(&mut tab.socket, |m| {
                if m["id"] == id + 1 {
                    assert_eq!(m["result"], json!({}), "{m}");
                    acknowledged = true;
                }
                stopped |= m["method"] == "ServiceWorker.workerVersionUpdated"
                    && m["params"]["versions"][0]["runningStatus"] == "stopped";
                stopped && acknowledged
            })
            .await,
        );
        let method = if query == "response" {
            "Fetch.getResponseBody"
        } else {
            "Fetch.continueRequest"
        };
        events.extend(
            send_cdp_command(&mut tab.socket, id + 2, method, Some(&tab.worker), request).await,
        );
        let terminals: Vec<_> = events
            .iter()
            .filter(|m| {
                m["sessionId"] == tab.worker
                    && m["params"]["requestId"] == network_id
                    && matches!(
                        m["method"].as_str(),
                        Some("Network.loadingFailed" | "Network.loadingFinished")
                    )
            })
            .collect();
        assert_eq!(terminals.len(), 1, "{events:?}");
        assert_eq!(terminals[0]["params"]["errorText"], "net::ERR_ABORTED");
        assert_eq!(terminals[0]["params"]["canceled"], true);
        assert_eq!(
            events.last().unwrap()["error"]["message"],
            "RequestNotFound",
            "{events:?}"
        );
    }
    tab.close().await;
}
