use super::*;

type TestSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const FILL_THE_HEAP: &str = "const kept = []; for (;;) kept.push([1, 2, 3]);";

/// Two clients with one browser context and one page each.
struct TwoClients {
    faulty: TestSocket,
    faulty_session: String,
    peer: TestSocket,
    peer_session: String,
    server: tokio::task::JoinHandle<()>,
}

impl TwoClients {
    /// Returns `None` in the process of the caller, after `test_name` has passed
    /// in a process of its own.
    ///
    /// Without small heaps each test would have to fill V8's default heap, but
    /// their size is a flag of the whole process, where other tests can run too.
    async fn start_with_small_heaps(test_name: &str) -> Option<Self> {
        const HAS_OWN_PROCESS: &str = "MOLI_TEST_SMALL_HEAPS";

        if std::env::var_os(HAS_OWN_PROCESS).is_none() {
            let module = module_path!().split_once("::").expect("test module").1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{module}::{test_name}")])
                .env(HAS_OWN_PROCESS, "1")
                .output()
                .expect("run the test in its own process");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            // A name that matches no test succeeds as well.
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{test_name} failed in its own process:\n{stdout}\n{stderr}"
            );
            return None;
        }

        // V8 takes its flags before the first isolate.
        v8::V8::set_flags_from_string("--max-old-space-size=128");
        Some(Self::start().await)
    }

    async fn start() -> Self {
        let (addr, server) = spawn_test_protocol_server().await;
        let endpoint = discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint");

        let (mut faulty, _) = connect_async(&endpoint).await.unwrap();
        let faulty_context = cdp_create_browser_context(&mut faulty, 1).await;
        let faulty_target = cdp_create_attached_target(&mut faulty, 2, &faulty_context).await;

        let (mut peer, _) = connect_async(&endpoint).await.unwrap();
        let peer_context = cdp_create_browser_context(&mut peer, 1).await;
        let peer_target = cdp_create_attached_target(&mut peer, 2, &peer_context).await;

        Self {
            faulty,
            faulty_session: faulty_target.session_id,
            peer,
            peer_session: peer_target.session_id,
            server,
        }
    }

    async fn start_on_faulty_page(&mut self, id: u64, method: &str, params: serde_json::Value) {
        send_cdp_command_without_wait(
            &mut self.faulty,
            id,
            method,
            Some(&self.faulty_session),
            params,
        )
        .await;
    }

    async fn assert_peer_answers(&mut self, id: u64) {
        let messages = send_cdp_command(
            &mut self.peer,
            id,
            "Runtime.evaluate",
            Some(&self.peer_session),
            json!({"expression": "1 + 1", "returnByValue": true}),
        )
        .await;

        assert_eq!(
            messages.last().unwrap()["result"]["result"]["value"],
            2,
            "{messages:?}"
        );
    }

    /// Reads the output of the faulty page until it has crashed and has
    /// answered every command in `open_commands` with a failure.
    async fn assert_faulty_page_crashes(&mut self, open_commands: &[u64]) {
        let mut has_crashed = false;
        let mut unanswered = open_commands.to_vec();
        let messages = recv_until_match(&mut self.faulty, |message| {
            has_crashed |= message["method"] == "Inspector.targetCrashed";
            unanswered.retain(|id| message["id"] != json!(id));
            has_crashed && unanswered.is_empty()
        })
        .await;

        for id in open_commands {
            let answer = messages
                .iter()
                .find(|message| message["id"] == json!(id))
                .unwrap();
            assert!(
                answer["error"].is_object() || answer["result"]["exceptionDetails"].is_object(),
                "{answer}"
            );
        }
    }

    /// Runs `source` in a worker, sends it one message and returns what the page
    /// receives from it, up to and including its error. A second worker of the
    /// page has to answer after that.
    async fn receive_from_worker_until_its_error(&mut self, source: &str) -> serde_json::Value {
        let source = json!(source);
        self.start_on_faulty_page(
            10,
            "Runtime.evaluate",
            json!({
                "expression": format!(
                    "new Promise(resolve => {{ \
                       const start = source => new Worker(URL.createObjectURL(new Blob([source]))); \
                       const received = []; \
                       globalThis.healthy = start('onmessage = () => postMessage(0)'); \
                       globalThis.faulty = start({source}); \
                       healthy.onmessage = () => resolve(received); \
                       faulty.onmessage = event => received.push(event.data); \
                       faulty.onerror = event => {{ \
                         event.preventDefault(); \
                         received.push(event.message); \
                         healthy.postMessage(0); \
                       }}; \
                       faulty.postMessage(0); \
                     }})"
                ),
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )
        .await;
        let messages = recv_until_id(&mut self.faulty, 10).await;

        messages.last().unwrap()["result"]["result"]["value"].clone()
    }
}

#[tokio::test]
async fn websocket_page_with_a_full_heap_crashes_alone() {
    let Some(mut clients) =
        TwoClients::start_with_small_heaps("websocket_page_with_a_full_heap_crashes_alone").await
    else {
        return;
    };

    clients
        .start_on_faulty_page(
            10,
            "Runtime.evaluate",
            json!({"expression": "new Promise(() => {})", "awaitPromise": true}),
        )
        .await;
    clients
        .start_on_faulty_page(
            11,
            "Runtime.evaluate",
            json!({"expression": format!("(() => {{ {FILL_THE_HEAP} }})()")}),
        )
        .await;
    clients.assert_peer_answers(10).await;
    clients.assert_faulty_page_crashes(&[10, 11]).await;

    clients.assert_peer_answers(11).await;
    abort_test_cdp_server(clients.server).await;
}

#[tokio::test]
async fn websocket_document_script_with_a_full_heap_crashes_its_page() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_document_script_with_a_full_heap_crashes_its_page",
    )
    .await
    else {
        return;
    };

    clients
        .start_on_faulty_page(
            10,
            "Page.navigate",
            json!({"url": format!("data:text/html,<script>{FILL_THE_HEAP}</script>")}),
        )
        .await;
    // Whether the navigation still succeeds depends on when it commits.
    clients.assert_faulty_page_crashes(&[]).await;

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

/// The headroom for unwinding is enough for one of these listeners, but not for
/// all of them.
#[tokio::test]
async fn websocket_listeners_after_the_one_that_filled_the_heap_do_not_run() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_listeners_after_the_one_that_filled_the_heap_do_not_run",
    )
    .await
    else {
        return;
    };

    clients
        .start_on_faulty_page(
            10,
            "Page.navigate",
            json!({"url": "data:text/html,<script> \
                const lists = []; \
                for (let i = 0; i < 40; i++) addEventListener('load', () => { \
                    const kept = []; \
                    lists.push(kept); \
                    for (;;) kept.push([1, 2, 3]); \
                }); \
                </script>"}),
        )
        .await;
    clients.assert_faulty_page_crashes(&[]).await;

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

#[tokio::test]
async fn websocket_dedicated_worker_with_a_full_heap_reports_an_error() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_dedicated_worker_with_a_full_heap_reports_an_error",
    )
    .await
    else {
        return;
    };

    clients
        .start_on_faulty_page(
            10,
            "Runtime.evaluate",
            json!({
                "expression": format!(
                    "new Promise(resolve => {{ \
                       globalThis.worker = new Worker(URL.createObjectURL(new Blob([{FILL_THE_HEAP:?}]))); \
                       worker.onerror = event => {{ event.preventDefault(); resolve(event.message); }}; \
                     }})"
                ),
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )
        .await;
    let messages = recv_until_id(&mut clients.faulty, 10).await;
    assert_eq!(
        messages.last().unwrap()["result"]["result"]["value"],
        "The worker ran out of memory",
        "{messages:?}"
    );

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

#[tokio::test]
async fn websocket_worker_listeners_after_the_one_that_filled_the_heap_do_not_run() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_worker_listeners_after_the_one_that_filled_the_heap_do_not_run",
    )
    .await
    else {
        return;
    };

    let received = clients
        .receive_from_worker_until_its_error(&format!(
            "addEventListener('message', () => {{ {FILL_THE_HEAP} }}); \
             addEventListener('message', () => postMessage('second listener')); \
             addEventListener('message', () => postMessage('third listener'));"
        ))
        .await;
    assert_eq!(received, json!(["The worker ran out of memory"]));

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

/// A `FileReader` runs the microtasks between its `load` and `loadend` events.
#[tokio::test]
async fn websocket_worker_microtasks_after_a_full_heap_do_not_run() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_worker_microtasks_after_a_full_heap_do_not_run",
    )
    .await
    else {
        return;
    };

    let received = clients
        .receive_from_worker_until_its_error(&format!(
            "const reader = new FileReader(); \
             reader.onload = () => {{ \
               Promise.resolve().then(() => postMessage('microtask')); \
               {FILL_THE_HEAP} \
             }}; \
             reader.onloadend = () => postMessage('loadend'); \
             onmessage = () => reader.readAsText(new Blob(['text']));"
        ))
        .await;
    assert_eq!(received, json!(["The worker ran out of memory"]));

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

/// Nobody resumes the worker: it has to end although it still waits for the
/// debugger.
#[tokio::test]
async fn websocket_paused_worker_with_a_full_heap_reports_an_error() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_paused_worker_with_a_full_heap_reports_an_error",
    )
    .await
    else {
        return;
    };

    clients
        .start_on_faulty_page(
            10,
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true}),
        )
        .await;
    recv_until_id(&mut clients.faulty, 10).await;
    clients
        .start_on_faulty_page(
            11,
            "Runtime.evaluate",
            json!({
                "expression": "new Promise(resolve => { \
                    globalThis.worker = new Worker(URL.createObjectURL(new Blob(['postMessage(0)']))); \
                    worker.onmessage = () => resolve('the worker has started'); \
                    worker.onerror = event => { event.preventDefault(); resolve(event.message); }; \
                })",
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )
        .await;
    let messages = recv_until_match(&mut clients.faulty, |message| {
        message["method"] == "Target.attachedToTarget"
            && message["params"]["targetInfo"]["type"] == "worker"
    })
    .await;
    let attached = messages.last().unwrap();
    assert_eq!(attached["params"]["waitingForDebugger"], true, "{attached}");
    let worker_session = attached["params"]["sessionId"].as_str().unwrap();

    send_cdp_command_without_wait(
        &mut clients.faulty,
        12,
        "Runtime.evaluate",
        Some(worker_session),
        json!({"expression": format!("(() => {{ {FILL_THE_HEAP} }})()")}),
    )
    .await;
    let messages = recv_until_id(&mut clients.faulty, 11).await;
    assert_eq!(
        messages.last().unwrap()["result"]["result"]["value"],
        "The worker ran out of memory",
        "{messages:?}"
    );

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}

/// Its open fetch fails, its open install event too, and later fetches start it
/// again.
#[tokio::test]
async fn websocket_service_worker_with_a_full_heap_starts_again_for_the_next_fetch() {
    let Some(mut clients) = TwoClients::start_with_small_heaps(
        "websocket_service_worker_with_a_full_heap_starts_again_for_the_next_fetch",
    )
    .await
    else {
        return;
    };

    let active_worker = format!(
        "oninstall = () => skipWaiting(); \
         onactivate = event => event.waitUntil(clients.claim()); \
         onfetch = event => {{ \
             const isHeld = event.request.url.endsWith('/held'); \
             event.respondWith(isHeld ? new Promise(() => {{}}) : new Response('from the worker')); \
         }}; \
         onmessage = () => {{ {FILL_THE_HEAP} }};"
    );
    let installing_worker = format!(
        "oninstall = event => {{ \
             event.waitUntil(new Promise(() => {{}})); \
             setTimeout(() => {{ {FILL_THE_HEAP} }}); \
         }};"
    );
    let script = |source: String| {
        get(move || async move { ([(header::CONTENT_TYPE, "text/javascript")], source) })
    };
    let fixture = Router::new()
        .route("/active.js", script(active_worker))
        .route("/installing.js", script(installing_worker))
        .fallback(get(|| async { axum::response::Html("<p>page</p>") }));
    let (fixture_addr, _fixture) =
        spawn_dedicated_fixture_server(fixture, "service-worker-heap-limit");
    clients
        .start_on_faulty_page(10, "Page.enable", json!({}))
        .await;
    clients
        .start_on_faulty_page(
            11,
            "Page.navigate",
            json!({"url": format!("http://{fixture_addr}/")}),
        )
        .await;
    recv_until_match(&mut clients.faulty, |message| {
        message["method"] == "Page.loadEventFired"
    })
    .await;

    clients
        .start_on_faulty_page(
            12,
            "Runtime.evaluate",
            json!({
                "expression": "(async () => { \
                    const read = path => \
                        fetch(path).then(response => response.text(), () => 'failed'); \
                    const container = navigator.serviceWorker; \
                    const controlled = new Promise(resolve => \
                        container.addEventListener('controllerchange', resolve)); \
                    await container.register('/active.js'); \
                    await controlled; \
                    const held = read('/held'); \
                    const results = [await read('/data')]; \
                    container.controller.postMessage('fill'); \
                    results.push(await held); \
                    results.push(await read('/data')); \
                    const { installing } = \
                        await container.register('/installing.js', { scope: '/other/' }); \
                    while (installing.state === 'installing') \
                        await new Promise(resolve => \
                            installing.addEventListener('statechange', resolve)); \
                    return [...results, installing.state]; \
                })()",
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )
        .await;
    let messages = recv_until_id(&mut clients.faulty, 12).await;
    assert_eq!(
        messages.last().unwrap()["result"]["result"]["value"],
        json!(["from the worker", "failed", "from the worker", "redundant"]),
        "{messages:?}"
    );

    clients.assert_peer_answers(10).await;
    abort_test_cdp_server(clients.server).await;
}
