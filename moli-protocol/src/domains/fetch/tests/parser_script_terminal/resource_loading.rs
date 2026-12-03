use super::*;
use std::sync::atomic::AtomicUsize;

#[derive(Clone, Copy)]
enum ScriptProducer {
    ParserBlocking,
    Defer,
    Async,
    Dynamic,
    Module,
    ModuleDependencies,
    DocumentWrite,
    ChildDocument,
    Preload,
}

impl ScriptProducer {
    fn html(self) -> &'static str {
        match self {
            Self::ParserBlocking => "<script src='/root.js'></script>",
            Self::Defer => "<script defer src='/root.js'></script>",
            Self::Async => "<script async src='/root.js'></script>",
            Self::Dynamic => {
                "<script>const s=document.createElement('script');s.src='/root.js';document.head.appendChild(s)</script>"
            }
            Self::Module | Self::ModuleDependencies => {
                "<script type='module' src='/root.js'></script>"
            }
            Self::DocumentWrite => {
                r#"<script>document.write('<script src="/root.js"><\/script>')</script>"#
            }
            Self::ChildDocument => r#"<iframe srcdoc="<script src='/root.js'></script>"></iframe>"#,
            Self::Preload => {
                r#"<link rel="preload" as="script" href="/root.js" onload="globalThis.scriptRan='preloaded';console.log('preload-ready')">"#
            }
        }
    }
}

async fn wait_for_resource_pause(ctx: &mut TestContext, url: &str) -> Value {
    let matches = |message: &Value| {
        message["method"] == "Fetch.requestPaused" && message["params"]["request"]["url"] == url
    };
    wait_until_scheduler_message(ctx, "resource Fetch pause", matches).await;
    ctx.sent
        .iter()
        .find(|message| matches(message))
        .unwrap()
        .clone()
}

async fn wait_for_preload_load(ctx: &mut TestContext) {
    wait_until_scheduler_message(ctx, "link preload load event", |message| {
        message["method"] == "Runtime.consoleAPICalled"
            && message["params"]["args"][0]["value"] == "preload-ready"
    })
    .await;
}

async fn script_uses_resource_interception(producer: ScriptProducer, response_stage: bool) {
    let network_source = if matches!(producer, ScriptProducer::Preload) {
        "globalThis.preloadSourceExecuted=true;"
    } else {
        "globalThis.scriptRan='network';"
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let script_hits = hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route(
                    "/page",
                    get(move || async move {
                        (
                            [("content-type", "text/html")],
                            format!("<!doctype html>{}", producer.html()),
                        )
                    }),
                )
                .route(
                    "/root.js",
                    get(move || {
                        script_hits.fetch_add(1, Ordering::SeqCst);
                        async move { ([("content-type", "text/javascript")], network_source) }
                    }),
                ),
        )
        .await
        .unwrap();
    });
    let mut ctx = TestContext::new();
    ctx.with_fixture(|conn| {
        conn.install_browser_context_fixture_for_test(attached_browser_context())
    });
    ctx.process_async(json!({"id":1,"sessionId":"SID-1","method":"Network.enable"}))
        .await;
    ctx.expect_result(1, json!({}), Some("SID-1"));
    ctx.process_async(json!({"id":2,"sessionId":"SID-1","method":"Fetch.enable","params":{
        "patterns":[{"urlPattern":"*","resourceType":"Script","requestStage":if response_stage { "Response" } else { "Request" }}]
    }})).await;
    ctx.expect_result(2, json!({}), Some("SID-1"));
    ctx.process_async(json!({"id":3,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{addr}/page")}})).await;
    let script_url = format!("http://{addr}/root.js");
    let paused = wait_for_resource_pause(&mut ctx, &script_url).await;
    if matches!(producer, ScriptProducer::Preload) {
        ctx.process_async(json!({"id":10,"sessionId":"SID-1","method":"Runtime.enable"}))
            .await;
        ctx.expect_result(10, json!({}), Some("SID-1"));
    }
    let request_id = paused["params"]["requestId"].clone();
    let network_id = paused["params"]["networkId"].clone();
    if matches!(producer, ScriptProducer::ChildDocument) {
        assert_ne!(paused["params"]["frameId"], "TID-1");
    }
    if response_stage {
        assert_eq!(paused["params"]["responseStatusCode"], 200);
        ctx.process_async(json!({"id":4,"sessionId":"SID-1","method":"Fetch.getResponseBody","params":{"requestId":request_id}})).await;
        let body = take_response_by_id(&mut ctx, 4);
        assert!(
            body.get("error").is_none(),
            "native response body must not need a Page command: {body:?}"
        );
        let text = body["result"]["body"].as_str().unwrap();
        let bytes = if body["result"]["base64Encoded"] == true {
            STANDARD.decode(text).unwrap()
        } else {
            text.as_bytes().to_vec()
        };
        assert_eq!(bytes, network_source.as_bytes());
    }
    let fulfilled_source: &[u8] = if matches!(producer, ScriptProducer::ModuleDependencies) {
        b"import './dependency.js';globalThis.scriptRan='fulfilled';"
    } else if matches!(producer, ScriptProducer::Preload) {
        b"globalThis.preloadSourceExecuted=true;"
    } else {
        b"globalThis.scriptRan='fulfilled';if(parent!==window)parent.scriptRan='fulfilled';"
    };
    ctx.process_async(
        json!({"id":5,"sessionId":"SID-1","method":"Fetch.fulfillRequest","params":{
            "requestId":request_id,"responseCode":200,
            "responseHeaders":[{"name":"Content-Type","value":"text/javascript"}],
            "body":STANDARD.encode(fulfilled_source)
        }}),
    )
    .await;
    ctx.expect_result(5, json!({}), Some("SID-1"));
    if matches!(producer, ScriptProducer::ModuleDependencies) {
        let dependency =
            wait_for_request_pause(&mut ctx, &format!("http://{addr}/dependency.js")).await;
        assert_ne!(dependency["params"]["networkId"], network_id);
        for (request_url, initiator_type) in [
            (script_url.clone(), "parser"),
            (format!("http://{addr}/dependency.js"), "script"),
        ] {
            let start = ctx
                .sent
                .iter()
                .find(|message| {
                    message["method"] == "Network.requestWillBeSent"
                        && message["params"]["request"]["url"] == request_url
                })
                .expect("each module must publish its own request start");
            assert_eq!(start["params"]["initiator"]["type"], initiator_type);
        }
        assert!(
            ctx.sent
                .iter()
                .any(|message| message["method"] == "Network.loadingFinished"
                    && message["params"]["requestId"] == network_id),
            "the root request must finish before its dependency is fulfilled"
        );
        ctx.process_async(
            json!({"id":7,"sessionId":"SID-1","method":"Fetch.fulfillRequest","params":{
                "requestId":dependency["params"]["requestId"],"responseCode":200,
                "responseHeaders":[{"name":"Content-Type","value":"text/javascript"}],
                "body":STANDARD.encode(b"globalThis.dependencyReady='ready';")
            }}),
        )
        .await;
        ctx.expect_result(7, json!({}), Some("SID-1"));
    }
    if matches!(producer, ScriptProducer::Preload) {
        wait_for_preload_load(&mut ctx).await;
    }
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let expression = if matches!(producer, ScriptProducer::ModuleDependencies) {
        "scriptRan+':'+dependencyReady"
    } else if matches!(producer, ScriptProducer::Preload) {
        "typeof preloadSourceExecuted+':'+scriptRan"
    } else {
        "scriptRan"
    };
    ctx.process_async(json!({"id":6,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":expression,"returnByValue":true}})).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 6)["result"]["result"]["value"],
        if matches!(producer, ScriptProducer::ModuleDependencies) {
            "fulfilled:ready"
        } else if matches!(producer, ScriptProducer::Preload) {
            "undefined:preloaded"
        } else {
            "fulfilled"
        }
    );
    assert_eq!(hits.load(Ordering::SeqCst), usize::from(response_stage));
    assert_eq!(
        ctx.sent
            .iter()
            .filter(|message| matches!(
                message["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && message["params"]["requestId"] == network_id)
            .count(),
        1
    );
    assert_eq!(
        ctx.sent
            .iter()
            .filter(|message| message["method"] == "Network.requestWillBeSent"
                && message["params"]["request"]["url"] == script_url)
            .count(),
        1
    );
    server.abort();
}

macro_rules! resource_interception_test {
    ($name:ident, $producer:ident, $response:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            tokio::task::LocalSet::new()
                .run_until(script_uses_resource_interception(
                    ScriptProducer::$producer,
                    $response,
                ))
                .await;
        }
    };
}

resource_interception_test!(
    parser_blocking_script_uses_native_resource_pause,
    ParserBlocking,
    false
);
resource_interception_test!(deferred_script_uses_native_resource_pause, Defer, false);
resource_interception_test!(async_script_uses_native_resource_pause, Async, false);
resource_interception_test!(dynamic_script_uses_native_resource_pause, Dynamic, false);
resource_interception_test!(module_script_uses_native_resource_pause, Module, false);
resource_interception_test!(
    document_write_script_uses_native_resource_pause,
    DocumentWrite,
    false
);
resource_interception_test!(
    child_script_uses_native_resource_pause,
    ChildDocument,
    false
);
resource_interception_test!(
    parser_blocking_script_supports_response_interception,
    ParserBlocking,
    true
);
resource_interception_test!(deferred_script_supports_response_interception, Defer, true);
resource_interception_test!(module_script_supports_response_interception, Module, true);

resource_interception_test!(
    module_dependencies_use_native_resource_pause,
    ModuleDependencies,
    false
);

resource_interception_test!(link_preload_uses_native_resource_pause, Preload, false);
resource_interception_test!(link_preload_supports_response_interception, Preload, true);

#[tokio::test(flavor = "multi_thread")]
async fn document_open_keeps_inflight_modulepreload_network_output_after_new_child() {
    document_open_modulepreload_network_output(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_cancels_modulepreload_transferred_by_document_open_once() {
    document_open_modulepreload_network_output(true).await;
}

async fn document_open_modulepreload_network_output(navigate_after_replacement: bool) {
    tokio::task::LocalSet::new().run_until(async {
        let requested = Arc::new(tokio::sync::Notify::new());
        let server_requested = requested.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new()
                .route("/page", get(|| async { axum::response::Html("<!doctype html><head><link rel=modulepreload href=/old.mjs></head><body>original</body>") }))
                .route("/replacement", get(|| async { axum::response::Html("<!doctype html><body>new navigation</body>") }))
                .route("/old.mjs", get(move || {
                    let gate = gate.clone();
                    let requested = server_requested.clone();
                    async move {
                        requested.notify_one();
                        gate.notified().await;
                        ([("content-type", "text/javascript")], "globalThis.preloadExecuted = true;")
                    }
                }))
            ).await.unwrap();
        });
        let mut ctx = TestContext::new();
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(attached_browser_context()));
        ctx.process_async(json!({"id":1,"sessionId":"SID-1","method":"Network.enable"})).await;
        ctx.expect_result(1, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":2,"sessionId":"SID-1","method":"Page.navigate","params":{
            "url":format!("http://{addr}/page")
        }})).await;
        let url = format!("http://{addr}/old.mjs");
        wait_until_scheduler_message(&mut ctx, "in-flight modulepreload start", |message| {
            message["method"] == "Network.requestWillBeSent" && message["params"]["request"]["url"] == url
        }).await;
        let started = ctx.sent.iter().find(|message| message["method"] == "Network.requestWillBeSent"
            && message["params"]["request"]["url"] == url).unwrap();
        assert_eq!(started["params"]["initiator"]["type"], "parser");
        let request_id = started["params"]["requestId"].clone();
        tokio::time::timeout(std::time::Duration::from_secs(2), requested.notified()).await
            .expect("modulepreload must reach transport before Document replacement");
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_and_wait_for_response_async(json!({"id":3,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"document.open();document.write('<!doctype html><body>replacement</body>');document.close();"
        }})).await;
        ctx.process_and_wait_for_response_async(json!({"id":4,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"const child=document.createElement('iframe');document.body.appendChild(child);String(!!child.contentWindow.document);", "returnByValue":true
        }})).await;
        assert_eq!(take_response_by_id(&mut ctx, 4)["result"]["result"]["value"], "true");
        if navigate_after_replacement {
            ctx.process_async(json!({"id":6,"sessionId":"SID-1","method":"Page.navigate","params":{
                "url":format!("http://{addr}/replacement")
            }})).await;
            wait_until_scheduler_message(&mut ctx, "replacement navigation commit", |message| {
                message["method"] == "Page.frameNavigated"
                    && message["params"]["frame"]["url"] == format!("http://{addr}/replacement")
            }).await;
        }
        release.notify_one();
        let terminal = if navigate_after_replacement { "Network.loadingFailed" } else { "Network.loadingFinished" };
        wait_until_scheduler_message(&mut ctx, "original modulepreload terminal", |message| {
            message["method"] == terminal && message["params"]["requestId"] == request_id
        }).await;
        assert_eq!(ctx.sent.iter().filter(|message| message["method"] == "Network.requestWillBeSent"
            && message["params"]["request"]["url"] == url).count(), 1);
        assert_eq!(ctx.sent.iter().filter(|message| matches!(message["method"].as_str(), Some("Network.loadingFinished"|"Network.loadingFailed"))
            && message["params"]["requestId"] == request_id).count(), 1);
        ctx.process_async(json!({"id":5,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"typeof preloadExecuted", "returnByValue":true
        }})).await;
        assert_eq!(take_response_by_id(&mut ctx, 5)["result"]["result"]["value"], "undefined");
        server.abort();
    }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_origin_prefetch_without_crossorigin_loads_without_acao() {
    cross_origin_prefetch(None, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_origin_prefetch_with_anonymous_crossorigin_fails_without_acao() {
    cross_origin_prefetch(Some("anonymous"), false).await;
}

async fn cross_origin_prefetch(crossorigin: Option<&str>, succeeds: bool) {
    tokio::task::LocalSet::new().run_until(async {
        let hits = Arc::new(AtomicUsize::new(0));
        let resource_hits = hits.clone();
        let resource_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let resource_addr = resource_listener.local_addr().unwrap();
        let resource_url = format!("http://{resource_addr}/next.html");
        let resource_server = tokio::spawn(async move {
            axum::serve(resource_listener, Router::new().route("/next.html", get(move || {
                resource_hits.fetch_add(1, Ordering::SeqCst);
                async { ([("content-type", "text/html")], "prefetched response") }
            }))).await.unwrap();
        });
        let page_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let page_addr = page_listener.local_addr().unwrap();
        let attribute = crossorigin.map_or_else(String::new, |value| format!("crossorigin='{value}'"));
        let html = format!("<!doctype html><link rel=prefetch href='{resource_url}' {attribute} onload=\"console.log('prefetch:load')\" onerror=\"console.log('prefetch:error')\"><body>page");
        let page_server = tokio::spawn(async move {
            axum::serve(page_listener, Router::new()
                .route("/empty", get(|| async { axum::response::Html("<!doctype html><body>initial page</body>") }))
                .route("/page", get(move || {
                let html = html.clone();
                async move { axum::response::Html(html) }
            }))).await.unwrap();
        });
        let mut ctx = TestContext::new();
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(attached_browser_context()));
        ctx.process_async(json!({"id":1,"sessionId":"SID-1","method":"Network.enable"})).await;
        ctx.expect_result(1, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":2,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{page_addr}/empty")}})).await;
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_async(json!({"id":3,"sessionId":"SID-1","method":"Runtime.enable"})).await;
        ctx.expect_result(3, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":4,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{page_addr}/page")}})).await;
        wait_until_scheduler_message(&mut ctx, "prefetch load or error event", |message| {
            message["method"] == "Runtime.consoleAPICalled"
                && matches!(message["params"]["args"][0]["value"].as_str(), Some("prefetch:load" | "prefetch:error"))
        }).await;
        let event = ctx.sent.iter().find(|message| message["method"] == "Runtime.consoleAPICalled"
            && message["params"]["args"][0]["value"].as_str().is_some_and(|value| value.starts_with("prefetch:"))).unwrap();
        assert_eq!(event["params"]["args"][0]["value"], if succeeds { "prefetch:load" } else { "prefetch:error" });
        let starts: Vec<_> = ctx.sent.iter().filter(|message| message["method"] == "Network.requestWillBeSent"
            && message["params"]["request"]["url"] == resource_url).collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["params"]["type"], "Fetch");
        let network_id = starts[0]["params"]["requestId"].clone();
        let terminal = if succeeds { "Network.loadingFinished" } else { "Network.loadingFailed" };
        wait_until_scheduler_message(&mut ctx, "prefetch Network terminal", |message| {
            message["method"] == terminal && message["params"]["requestId"] == network_id
        }).await;
        assert_eq!(ctx.sent.iter().filter(|message| matches!(message["method"].as_str(), Some("Network.loadingFinished" | "Network.loadingFailed"))
            && message["params"]["requestId"] == network_id).count(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        if succeeds {
            let response = ctx.sent.iter().find(|message| message["method"] == "Network.responseReceived"
                && message["params"]["requestId"] == network_id).unwrap();
            assert_eq!(response["params"]["response"]["status"], 200);
            let headers = response["params"]["response"]["headers"].as_object().unwrap();
            assert!(!headers.keys().any(|name| name.eq_ignore_ascii_case("access-control-allow-origin")));
            ctx.process_async(json!({"id":5,"sessionId":"SID-1","method":"Network.getResponseBody","params":{"requestId":network_id}})).await;
            let response = take_response_by_id(&mut ctx, 5);
            let body = response["result"]["body"].as_str().unwrap();
            let bytes = if response["result"]["base64Encoded"] == true { STANDARD.decode(body).unwrap() } else { body.as_bytes().to_vec() };
            assert_eq!(bytes, b"prefetched response");
        }
        resource_server.abort();
        page_server.abort();
    }).await;
}

#[derive(Clone, Copy)]
enum ServiceWorkerResource {
    Script,
    Stylesheet,
    Preload,
}

async fn service_worker_resource_keeps_request_and_response_interception(
    resource: ServiceWorkerResource,
) {
    tokio::task::LocalSet::new().run_until(async {
        let stylesheet = matches!(resource, ServiceWorkerResource::Stylesheet);
        let preload = matches!(resource, ServiceWorkerResource::Preload);
        let (resource_path, resource_type, controlled_html, network_source) = if stylesheet {
            ("/app.css", "Stylesheet", "<!doctype html><body><link rel='stylesheet' href='/app.css'>probe</body>", "body { color: red }")
        } else if preload {
            ("/app.js", "Script", "<!doctype html><link rel='preload' as='script' href='/app.js' onload=\"globalThis.preloadReady=true;console.log('preload-ready')\">", "globalThis.scriptRan='network';")
        } else {
            ("/app.js", "Script", "<!doctype html><script src='/app.js'></script>", "globalThis.scriptRan='network';")
        };
        let hits = Arc::new(AtomicUsize::new(0));
        let script_hits = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new()
                .route("/setup", get(|| async { ([("content-type", "text/html")], "<!doctype html>setup") }))
                .route("/controlled", get(move || async move { ([("content-type", "text/html")], controlled_html) }))
                .route("/worker.js", get(|| async { ([("content-type", "text/javascript")], r#"
self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(clients.claim()));
self.addEventListener('fetch', event => {
  const path = new URL(event.request.url).pathname;
  if (path === '/app.js' || path === '/app.css') {
    const marker = 'worker:' + event.request.headers.get('x-resource-probe');
    const css = path.endsWith('.css');
    const body = css ? '/* ' + marker + ' */ body { color: rgb(1, 2, 3) }' : 'globalThis.scriptRan=' + JSON.stringify(marker) + ';';
    event.respondWith(new Response(body, {
      headers: {'Content-Type': css ? 'text/css' : 'text/javascript'}
    }));
  }
});
"#) }))
                .route(resource_path, get(move || { script_hits.fetch_add(1, Ordering::SeqCst); async move { ([("content-type", "text/plain")], network_source) } }))
            ).await.unwrap();
        });
        let mut ctx = TestContext::new();
        with_loaded_http_document(&mut ctx, &format!("http://{addr}/setup"), "SID-1", "TID-1").await;
        ctx.process_async(json!({"id":91000,"sessionId":"SID-1","method":"Runtime.enable"})).await;
        ctx.expect_result(91000, json!({}), Some("SID-1"));
        ctx.process_and_wait_for_response_async(json!({"id":91001,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"(async()=>{await navigator.serviceWorker.register('/worker.js');await navigator.serviceWorker.ready;if(!navigator.serviceWorker.controller)await new Promise(resolve=>navigator.serviceWorker.addEventListener('controllerchange',resolve,{once:true}));return true;})()",
            "awaitPromise":true,"returnByValue":true
        }})).await;
        let registered = take_response_by_id(&mut ctx, 91001);
        assert_eq!(registered["result"]["result"]["value"], true, "{registered}");
        ctx.take_all();
        ctx.process_async(json!({"id":91002,"sessionId":"SID-1","method":"Network.enable"})).await;
        ctx.expect_result(91002, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":91003,"sessionId":"SID-1","method":"Fetch.enable","params":{"patterns":[{"urlPattern":format!("*{resource_path}"),"resourceType":resource_type}]}})).await;
        ctx.expect_result(91003, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":91004,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{addr}/controlled")}})).await;
        let resource_url = format!("http://{addr}{resource_path}");
        let request = wait_for_resource_pause(&mut ctx, &resource_url).await;
        assert!(request["params"]["responseStatusCode"].is_null());
        ctx.process_async(json!({"id":91005,"sessionId":"SID-1","method":"Fetch.continueRequest","params":{
            "requestId":request["params"]["requestId"],"interceptResponse":true,
            "headers":[{"name":"X-Resource-Probe","value":"yes"}]
        }})).await;
        ctx.expect_result(91005, json!({}), Some("SID-1"));
        let is_response = |message: &Value| message["method"] == "Fetch.requestPaused" && message["params"]["request"]["url"] == resource_url && message["params"]["responseStatusCode"] == 200;
        wait_until_scheduler_message(&mut ctx, "Service Worker resource response pause", is_response).await;
        let response = ctx.sent.iter().find(|message| is_response(message)).unwrap().clone();
        assert_eq!(response["params"]["networkId"], request["params"]["networkId"]);
        ctx.process_async(json!({"id":91006,"sessionId":"SID-1","method":"Fetch.getResponseBody","params":{"requestId":response["params"]["requestId"]}})).await;
        let body = take_response_by_id(&mut ctx, 91006);
        let text = body["result"]["body"].as_str().unwrap();
        let bytes = if body["result"]["base64Encoded"] == true { STANDARD.decode(text).unwrap() } else { text.as_bytes().to_vec() };
        assert!(String::from_utf8(bytes).unwrap().contains("worker:yes"));
        ctx.process_async(json!({"id":91007,"sessionId":"SID-1","method":"Fetch.continueResponse","params":{"requestId":response["params"]["requestId"]}})).await;
        ctx.expect_result(91007, json!({}), Some("SID-1"));
        if preload {
            wait_for_preload_load(&mut ctx).await;
        }
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_async(json!({"id":91008,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":if stylesheet { "getComputedStyle(document.body).color" } else if preload { "typeof scriptRan+':'+preloadReady" } else { "scriptRan" },"returnByValue":true}})).await;
        assert_eq!(take_response_by_id(&mut ctx, 91008)["result"]["result"]["value"], if stylesheet { "rgb(1, 2, 3)" } else if preload { "undefined:true" } else { "worker:yes" });
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(ctx.sent.iter().filter(|message| matches!(message["method"].as_str(),Some("Network.loadingFinished"|"Network.loadingFailed")) && message["params"]["requestId"] == request["params"]["networkId"]).count(), 1);
        server.abort();
    }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn service_worker_script_keeps_request_and_response_interception() {
    service_worker_resource_keeps_request_and_response_interception(ServiceWorkerResource::Script)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn service_worker_stylesheet_keeps_request_and_response_interception() {
    service_worker_resource_keeps_request_and_response_interception(
        ServiceWorkerResource::Stylesheet,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn service_worker_link_preload_keeps_request_and_response_interception() {
    service_worker_resource_keeps_request_and_response_interception(ServiceWorkerResource::Preload)
        .await;
}

async fn replaced_child_document_intercepts_script_and_stylesheet(via_cdp: bool) {
    let hits = Arc::new(AtomicUsize::new(0));
    let js_hits = hits.clone();
    let css_hits = hits.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new()
            .route("/page", get(|| async { ([ ("content-type", "text/html") ],
                "<!doctype html><body><iframe id='frame' srcdoc='<body>old</body>'></iframe>") }))
            .route("/probe.js", get(move || { js_hits.fetch_add(1, Ordering::SeqCst); async {
                ([("content-type", "text/javascript")], "parent.replacementScriptRan=true;")
            }}))
            .route("/probe.css", get(move || { css_hits.fetch_add(1, Ordering::SeqCst); async {
                ([("content-type", "text/css")], "#probe { color: rgb(1, 2, 3) }")
            }}))
        ).await.unwrap();
    });
    let mut ctx = TestContext::new();
    ctx.with_fixture(|conn| {
        conn.install_browser_context_fixture_for_test(attached_browser_context())
    });
    ctx.process_async(json!({"id":1,"sessionId":"SID-1","method":"Network.enable"}))
        .await;
    ctx.expect_result(1, json!({}), Some("SID-1"));
    ctx.process_async(json!({"id":2,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{addr}/page")}})).await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    ctx.process_async(json!({"id":3,"sessionId":"SID-1","method":"Page.getFrameTree"}))
        .await;
    let child_frame =
        take_response_by_id(&mut ctx, 3)["result"]["frameTree"]["childFrames"][0]["frame"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
    ctx.process_async(json!({"id":0,"sessionId":"SID-1","method":"Page.setLifecycleEventsEnabled","params":{"enabled":true}})).await;
    ctx.expect_result(0, json!({}), Some("SID-1"));
    ctx.process_async(json!({"id":4,"sessionId":"SID-1","method":"Fetch.enable","params":{"patterns":[
        {"urlPattern":"*","resourceType":"Script"},{"urlPattern":"*","resourceType":"Stylesheet"}
    ]}})).await;
    ctx.expect_result(4, json!({}), Some("SID-1"));
    ctx.sent.clear();
    let html = format!(
        "<!doctype html><body><p id='probe'>replacement</p><script src='http://{addr}/probe.js'></script><link rel='stylesheet' href='http://{addr}/probe.css'>"
    );
    let command = if via_cdp {
        json!({"id":5,"sessionId":"SID-1","method":"Page.setDocumentContent","params":{"frameId":child_frame,"html":html}})
    } else {
        let source = serde_json::to_string(&html).unwrap();
        json!({"id":5,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":format!("(()=>{{const d=document.querySelector('iframe').contentDocument;d.open();d.write({source});d.close();}})()")}})
    };
    ctx.process_async(command).await;
    let mut network_ids = Vec::new();
    for (index, path) in ["/probe.js", "/probe.css"].into_iter().enumerate() {
        let url = format!("http://{addr}{path}");
        let pause = wait_for_request_pause(&mut ctx, &url).await;
        assert_eq!(pause["params"]["frameId"], child_frame);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            index,
            "paused resources must not reach transport"
        );
        let network_id = pause["params"]["networkId"].clone();
        assert!(network_id.is_string());
        ctx.process_async(json!({"id":20+index,"sessionId":"SID-1","method":"Fetch.continueRequest","params":{"requestId":pause["params"]["requestId"]}})).await;
        ctx.expect_result(20 + index as u64, json!({}), Some("SID-1"));
        wait_until_scheduler_message(&mut ctx, "replacement resource terminal", |message| {
            message["method"] == "Network.loadingFinished"
                && message["params"]["requestId"] == network_id
        })
        .await;
        assert_eq!(
            ctx.sent
                .iter()
                .filter(|message| message["method"] == "Network.requestWillBeSent"
                    && message["params"]["request"]["url"] == url)
                .count(),
            1
        );
        network_ids.push(network_id);
    }
    let replacement_loader = ctx
        .sent
        .iter()
        .find(|message| {
            message["method"] == "Page.documentOpened"
                && message["params"]["frame"]["id"] == child_frame
        })
        .expect("replacement must publish its Document identity")["params"]["frame"]["loaderId"]
        .clone();
    wait_until_scheduler_message(&mut ctx, "replacement child Document load", |message| {
        message["method"] == "Page.lifecycleEvent"
            && message["params"]["frameId"] == child_frame
            && message["params"]["loaderId"] == replacement_loader
            && message["params"]["name"] == "load"
    })
    .await;
    ctx.process_async(json!({"id":30,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
        "expression":"(()=>{const w=document.querySelector('iframe').contentWindow;return [replacementScriptRan,w.getComputedStyle(w.document.querySelector('#probe')).color]})()", "returnByValue":true
    }})).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 30)["result"]["result"]["value"],
        json!([true, "rgb(1, 2, 3)"])
    );
    for network_id in network_ids {
        let terminals: Vec<_> = ctx
            .sent
            .iter()
            .filter(|message| {
                matches!(
                    message["method"].as_str(),
                    Some("Network.loadingFinished" | "Network.loadingFailed")
                ) && message["params"]["requestId"] == network_id
            })
            .collect();
        assert_eq!(terminals.len(), 1, "{terminals:?}");
        assert_eq!(terminals[0]["method"], "Network.loadingFinished");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn child_document_open_preserves_resource_interception_context() {
    tokio::task::LocalSet::new()
        .run_until(replaced_child_document_intercepts_script_and_stylesheet(
            false,
        ))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn child_set_document_content_preserves_resource_interception_context() {
    tokio::task::LocalSet::new()
        .run_until(replaced_child_document_intercepts_script_and_stylesheet(
            true,
        ))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replacing_child_document_cancels_paused_script_with_one_network_terminal() {
    tokio::task::LocalSet::new().run_until(async {
        let hits = Arc::new(AtomicUsize::new(0));
        let script_hits = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new()
                .route("/page", get(|| async { ([("content-type", "text/html")],
                    "<!doctype html><body><iframe srcdoc='<body>old</body>'></iframe>") }))
                .route("/blocked.js", get(move || { script_hits.fetch_add(1, Ordering::SeqCst); async {
                    ([("content-type", "text/javascript")], "parent.cancelledScriptRan=true;")
                }}))
            ).await.unwrap();
        });
        let mut ctx = TestContext::new();
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(attached_browser_context()));
        ctx.process_async(json!({"id":1,"sessionId":"SID-1","method":"Network.enable"})).await;
        ctx.expect_result(1, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":2,"sessionId":"SID-1","method":"Fetch.enable","params":{
            "patterns":[{"urlPattern":"*","resourceType":"Script"}]
        }})).await;
        ctx.expect_result(2, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":3,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{addr}/page")}})).await;
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.sent.clear();

        let script_url = format!("http://{addr}/blocked.js");
        let html = serde_json::to_string(&format!(
            "<!doctype html><body><script src='{script_url}'></script>"
        )).unwrap();
        ctx.process_async(json!({"id":4,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":format!("(()=>{{const d=document.querySelector('iframe').contentDocument;d.open();d.write({html});d.close();}})()")
        }})).await;
        let pause = wait_for_request_pause(&mut ctx, &script_url).await;
        let fetch_id = pause["params"]["requestId"].as_str().unwrap().to_owned();
        let network_id = pause["params"]["networkId"].clone();
        assert!(network_id.is_string());
        assert_ne!(pause["params"]["frameId"], "TID-1");
        assert!(ctx.with_fixture(|conn| conn.pending_fetch_request_session_route(&fetch_id).is_some()));

        ctx.process_async(json!({"id":5,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"(()=>{const d=document.querySelector('iframe').contentDocument;d.open();d.write('<!doctype html><body>replacement</body>');d.close();})()"
        }})).await;
        // Retirement emits a failure before the native loader has necessarily
        // observed cancellation. Wait for its completion to retire the Fetch
        // residence as well, so counting terminals cannot pass prematurely.
        ctx.wait_until_scheduler_state("cancelled native script residence retired", |conn| {
            conn.pending_fetch_request_session_route(&fetch_id).is_none()
        }).await;
        ctx.process_async(json!({"id":6,"sessionId":"SID-1","method":"Runtime.evaluate","params":{
            "expression":"[document.querySelector('iframe').contentDocument.body.textContent,typeof cancelledScriptRan]",
            "returnByValue":true
        }})).await;
        assert_eq!(take_response_by_id(&mut ctx, 6)["result"]["result"]["value"], json!(["replacement", "undefined"]));
        let terminals: Vec<_> = ctx.sent.iter().filter(|message| {
            matches!(message["method"].as_str(), Some("Network.loadingFinished" | "Network.loadingFailed"))
                && message["params"]["requestId"] == network_id
        }).collect();
        assert_eq!(terminals.len(), 1, "{terminals:?}");
        assert_eq!(terminals[0]["method"], "Network.loadingFailed");
        assert_eq!(terminals[0]["params"]["errorText"], "net::ERR_ABORTED");
        assert_eq!(ctx.sent.iter().filter(|message| message["method"] == "Network.requestWillBeSent"
            && message["params"]["request"]["url"] == script_url).count(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        server.abort();
    }).await;
}
