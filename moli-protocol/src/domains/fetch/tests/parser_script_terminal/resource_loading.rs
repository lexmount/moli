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
        }
    }
}

async fn script_uses_resource_interception(producer: ScriptProducer, response_stage: bool) {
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
                        async {
                            (
                                [("content-type", "text/javascript")],
                                "globalThis.scriptRan='network';",
                            )
                        }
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
    let paused = wait_for_request_pause(&mut ctx, &script_url).await;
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
        assert_eq!(bytes, b"globalThis.scriptRan='network';");
    }
    let fulfilled_source: &[u8] = if matches!(producer, ScriptProducer::ModuleDependencies) {
        b"import './dependency.js';globalThis.scriptRan='fulfilled';"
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
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let expression = if matches!(producer, ScriptProducer::ModuleDependencies) {
        "scriptRan+':'+dependencyReady"
    } else {
        "scriptRan"
    };
    ctx.process_async(json!({"id":6,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":expression,"returnByValue":true}})).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 6)["result"]["result"]["value"],
        if matches!(producer, ScriptProducer::ModuleDependencies) {
            "fulfilled:ready"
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

#[tokio::test(flavor = "multi_thread")]
async fn service_worker_script_keeps_request_and_response_interception() {
    tokio::task::LocalSet::new().run_until(async {
        let hits = Arc::new(AtomicUsize::new(0));
        let script_hits = hits.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new()
                .route("/setup", get(|| async { ([("content-type", "text/html")], "<!doctype html>setup") }))
                .route("/controlled", get(|| async { ([("content-type", "text/html")], "<!doctype html><script src='/app.js'></script>") }))
                .route("/worker.js", get(|| async { ([("content-type", "text/javascript")], r#"
self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(clients.claim()));
self.addEventListener('fetch', event => {
  if (new URL(event.request.url).pathname === '/app.js') {
    const marker = 'worker:' + event.request.headers.get('x-resource-probe');
    event.respondWith(new Response('globalThis.scriptRan=' + JSON.stringify(marker) + ';', {
      headers: {'Content-Type': 'text/javascript'}
    }));
  }
});
"#) }))
                .route("/app.js", get(move || { script_hits.fetch_add(1, Ordering::SeqCst); async { ([("content-type", "text/javascript")], "globalThis.scriptRan='network';") } }))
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
        ctx.process_async(json!({"id":91003,"sessionId":"SID-1","method":"Fetch.enable","params":{"patterns":[{"urlPattern":"*/app.js","resourceType":"Script"}]}})).await;
        ctx.expect_result(91003, json!({}), Some("SID-1"));
        ctx.process_async(json!({"id":91004,"sessionId":"SID-1","method":"Page.navigate","params":{"url":format!("http://{addr}/controlled")}})).await;
        let script_url = format!("http://{addr}/app.js");
        let request = wait_for_request_pause(&mut ctx, &script_url).await;
        assert!(request["params"]["responseStatusCode"].is_null());
        ctx.process_async(json!({"id":91005,"sessionId":"SID-1","method":"Fetch.continueRequest","params":{
            "requestId":request["params"]["requestId"],"interceptResponse":true,
            "headers":[{"name":"X-Resource-Probe","value":"yes"}]
        }})).await;
        ctx.expect_result(91005, json!({}), Some("SID-1"));
        let is_response = |message: &Value| message["method"] == "Fetch.requestPaused" && message["params"]["request"]["url"] == script_url && message["params"]["responseStatusCode"] == 200;
        wait_until_scheduler_message(&mut ctx, "Service Worker script response pause", is_response).await;
        let response = ctx.sent.iter().find(|message| is_response(message)).unwrap().clone();
        assert_eq!(response["params"]["networkId"], request["params"]["networkId"]);
        ctx.process_async(json!({"id":91006,"sessionId":"SID-1","method":"Fetch.getResponseBody","params":{"requestId":response["params"]["requestId"]}})).await;
        let body = take_response_by_id(&mut ctx, 91006);
        let text = body["result"]["body"].as_str().unwrap();
        let bytes = if body["result"]["base64Encoded"] == true { STANDARD.decode(text).unwrap() } else { text.as_bytes().to_vec() };
        assert!(String::from_utf8(bytes).unwrap().contains("worker:yes"));
        ctx.process_async(json!({"id":91007,"sessionId":"SID-1","method":"Fetch.continueResponse","params":{"requestId":response["params"]["requestId"]}})).await;
        ctx.expect_result(91007, json!({}), Some("SID-1"));
        wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
        ctx.process_async(json!({"id":91008,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":"scriptRan","returnByValue":true}})).await;
        assert_eq!(take_response_by_id(&mut ctx, 91008)["result"]["result"]["value"], "worker:yes");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(ctx.sent.iter().filter(|message| matches!(message["method"].as_str(),Some("Network.loadingFinished"|"Network.loadingFailed")) && message["params"]["requestId"] == request["params"]["networkId"]).count(), 1);
        server.abort();
    }).await;
}
