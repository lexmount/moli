use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Default)]
struct PopupResponseRecords {
    requests: Arc<AtomicUsize>,
    scripts: Arc<Mutex<Vec<Value>>>,
}

async fn opener_document() -> impl IntoResponse {
    (
        [(CONTENT_TYPE.as_str(), "text/html")],
        r#"<!doctype html><title>opener</title><body>popup response owner<script>
        globalThis.storageChange = new Promise(resolve => {
            addEventListener('storage', event => resolve([
                event.key, event.oldValue, event.newValue, event.url,
                event.storageArea === localStorage, event.isTrusted
            ]), {once: true});
        });
        </script></body>"#,
    )
}

async fn popup_document(
    axum::extract::State(records): axum::extract::State<PopupResponseRecords>,
) -> impl IntoResponse {
    records.requests.fetch_add(1, Ordering::SeqCst);
    (
        [(CONTENT_TYPE.as_str(), "text/html")],
        r#"<!doctype html><title>popup</title><script>
        globalThis.__before = sessionStorage.getItem('probe');
        globalThis.__runs = Number(sessionStorage.getItem('side-effects') || 0) + 1;
        sessionStorage.setItem('side-effects', String(__runs));
        sessionStorage.setItem('probe', 'child');
        localStorage.setItem('popup-side-effects', String(__runs));
        const record = {before: __before, runs: __runs, hasOpener: opener !== null};
        const xhr = new XMLHttpRequest();
        xhr.open('POST', '/record', false);
        xhr.send(JSON.stringify(record));
        </script>"#,
    )
}

async fn record_popup_script(
    axum::extract::State(records): axum::extract::State<PopupResponseRecords>,
    body: String,
) -> StatusCode {
    records
        .scripts
        .lock()
        .push(serde_json::from_str(&body).expect("popup script posts a JSON record"));
    StatusCode::OK
}

async fn attach_popup_session(ctx: &mut TestContext, id: u64, target_id: &str) -> String {
    ctx.process_async(json!({
        "id": id, "method": "Target.attachToTarget",
        "params": {"targetId": target_id, "flatten": true}
    }))
    .await;
    take_response_by_id(ctx, id)["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn create_opener(ctx: &mut TestContext, url: &str) -> (String, String) {
    ctx.process_async(json!({
        "id": 1, "method": "Target.createTarget", "params": {"url": url}
    }))
    .await;
    let opener_id = take_response_by_id(ctx, 1)["result"]["targetId"]
        .as_str()
        .expect("created opener target")
        .to_owned();
    let context_id = ctx.with_fixture(|conn| conn.browser_context.as_ref().unwrap().id.clone());
    ctx.wait_until_scheduler_state("opener document committed", |conn| {
        conn.browser_context_by_id(&context_id)
            .and_then(|context| loaded_page_for_target(context, &opener_id))
            .is_some_and(|page| page.final_url().as_str() == url)
    })
    .await;
    (context_id, attach_popup_session(ctx, 2, &opener_id).await)
}

async fn assert_popup_response_has_one_script_owner(
    source: &str,
    features: &str,
    suppress_opener: bool,
) {
    let records = PopupResponseRecords::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_records = records.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/opener", get(opener_document))
                .route("/popup", get(popup_document))
                .route("/record", axum::routing::post(record_popup_script))
                .with_state(server_records),
        )
        .await
        .unwrap();
    });
    let opener_url = format!("http://{addr}/opener");
    let popup_url = format!("http://{addr}/popup");
    let mut ctx = TestContext::new();
    enable_root_target_discovery_for_test(&mut ctx);
    ctx.enable_background_navigation_scheduler_for_test();
    tokio::task::LocalSet::new()
        .run_until(async {
            let (context_id, opener_session) = create_opener(&mut ctx, &opener_url).await;
            let action = if source == "window" {
                format!(
                    "window.open({}, '_blank', {}) === null",
                    json!(popup_url),
                    json!(features)
                )
            } else {
                format!(
                    r#"(() => {{
                      const element = document.createElement({});
                      element.href = {};
                      element.target = '_blank';
                      element.rel = {};
                      const map = document.createElement('map');
                      map.name = 'popup-map';
                      document.body.appendChild(map);
                      map.appendChild(element);
                      return element.click() === undefined;
                    }})()"#,
                    json!(source),
                    json!(popup_url),
                    json!(features),
                )
            };
            ctx.take_all();
            ctx.process_async(json!({
                "id": 3, "method": "Runtime.evaluate", "sessionId": opener_session,
                "params": {
                    "expression": format!("sessionStorage.setItem('probe', 'parent');{action}"),
                    "returnByValue": true
                }
            }))
            .await;
            let opened = take_response_by_id(&mut ctx, 3);
            assert_eq!(
                opened["result"]["result"]["value"],
                if source == "window" { suppress_opener } else { true },
                "{source}, {features}: {opened:?}"
            );
            let messages = ctx.take_all();
            let created = messages
                .iter()
                .filter(|message| {
                    message["method"] == "Target.targetCreated"
                        && message["params"]["targetInfo"]["type"] == "page"
                        && message["params"]["targetInfo"]["url"] == popup_url
                })
                .collect::<Vec<_>>();
            assert_eq!(created.len(), 1, "{source}, {features}: {messages:?}");
            let popup_id = created[0]["params"]["targetInfo"]["targetId"]
                .as_str()
                .unwrap()
                .to_owned();
            ctx.wait_until_scheduler_state("popup response script completed", |conn| {
                conn.browser_context_by_id(&context_id)
                    .and_then(|context| loaded_page_for_target(context, &popup_id))
                    .is_some_and(|page| page.final_url().as_str() == popup_url)
                    && !records.scripts.lock().is_empty()
            })
            .await;
            let popup_session = attach_popup_session(&mut ctx, 4, &popup_id).await;
            ctx.process_async(json!({
                "id": 5, "method": "Runtime.evaluate", "sessionId": popup_session,
                "params": {
                    "expression": "JSON.stringify([__before,__runs,sessionStorage.getItem('side-effects'),opener === null])",
                    "returnByValue": true
                }
            }))
            .await;
            let snapshot = take_response_by_id(&mut ctx, 5);
            let before = if suppress_opener {
                Value::Null
            } else {
                json!("parent")
            };
            assert_eq!(
                snapshot["result"]["result"]["value"],
                json!([before, 1, "1", suppress_opener]).to_string(),
                "{source}, {features}: {snapshot:?}"
            );
            assert_eq!(records.requests.load(Ordering::SeqCst), 1);
            assert_eq!(
                *records.scripts.lock(),
                vec![json!({"before": before, "runs": 1, "hasOpener": !suppress_opener})],
                "{source}, {features}: one HTTP response must execute once"
            );
            ctx.process_async(json!({
                "id": 6, "method": "Runtime.evaluate", "sessionId": opener_session,
                "params": {"expression": "sessionStorage.getItem('probe')", "returnByValue": true}
            }))
            .await;
            assert_eq!(
                take_response_by_id(&mut ctx, 6)["result"]["result"]["value"],
                "parent"
            );
            ctx.process_and_wait_for_response_async(json!({
                "id": 8, "method": "Runtime.evaluate", "sessionId": opener_session,
                "params": {
                    "expression": "storageChange", "awaitPromise": true,
                    "returnByValue": true
                }
            }))
            .await;
            assert_eq!(
                take_response_by_id(&mut ctx, 8)["result"]["result"]["value"],
                json!(["popup-side-effects", null, "1", popup_url, true, true]),
                "{source}, {features}: a native popup must notify the other localStorage Window"
            );
            ctx.process_async(json!({
                "id": 7, "method": "Target.closeTarget", "params": {"targetId": popup_id}
            }))
            .await;
            assert_eq!(take_response_by_id(&mut ctx, 7)["result"]["success"], true);
        })
        .await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn window_open_noopener_response_has_one_script_owner() {
    for (features, suppress_opener) in [
        ("", false),
        ("noopener", true),
        ("noreferrer", true),
        ("popup,noopener", true),
    ] {
        assert_popup_response_has_one_script_owner("window", features, suppress_opener).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hyperlink_noopener_response_has_one_script_owner() {
    for source in ["a", "area"] {
        for (rel, suppress_opener) in [
            ("", true),
            ("opener", false),
            ("noopener", true),
            ("noreferrer", true),
        ] {
            assert_popup_response_has_one_script_owner(source, rel, suppress_opener).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn named_popup_retains_its_document_on_direct_and_intercepted_no_content() {
    tokio::task::LocalSet::new()
        .run_until(check_named_popup_no_content())
        .await;
}

async fn check_named_popup_no_content() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/opener", get(opener_document))
                .route("/original", get(opener_document))
                .route("/204", get(|| async { StatusCode::NO_CONTENT }))
                .route("/205", get(|| async { StatusCode::RESET_CONTENT }))
                .route("/continue", get(opener_document)),
        )
        .await
        .unwrap();
    });
    let opener_url = format!("http://{addr}/opener");
    let original_url = format!("http://{addr}/original");
    let mut ctx = TestContext::new();
    enable_root_target_discovery_for_test(&mut ctx);
    ctx.enable_background_navigation_scheduler_for_test();
    let (_, opener) = create_opener(&mut ctx, &opener_url).await;
    ctx.sent.clear();
    ctx.process_async(json!({
        "id": 3, "method": "Runtime.evaluate", "sessionId": opener,
        "params": {
            "expression": format!("window.p = window.open('{original_url}', 'report'); p !== null")
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 3)["result"]["result"]["value"],
        true
    );
    let created = ctx.take_first_matching("named popup", |event| {
        event["method"] == "Target.targetCreated"
            && event["params"]["targetInfo"]["type"] == "page"
            && event["params"]["targetInfo"]["url"] == original_url
    });
    let popup_id = created["params"]["targetInfo"]["targetId"]
        .as_str()
        .unwrap();
    wait_for_committed_popup_url(&mut ctx, popup_id, &original_url).await;
    let popup = attach_popup_session(&mut ctx, 4, popup_id).await;
    ctx.process_async(json!({
        "id": 5, "method": "Network.enable", "sessionId": popup
    }))
    .await;
    ctx.expect_result(5, json!({}), Some(&popup));
    ctx.process_async(json!({
        "id": 6, "method": "Runtime.evaluate", "sessionId": opener,
        "params": {"expression": "window.originalDocument = p.document; p.marker = 73"}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 6)["result"]["result"]["value"],
        73
    );

    for (index, (path, status)) in [
        ("204", StatusCode::NO_CONTENT),
        ("205", StatusCode::RESET_CONTENT),
        ("fulfill", StatusCode::NO_CONTENT),
        ("continue", StatusCode::RESET_CONTENT),
    ]
    .into_iter()
    .enumerate()
    {
        if path == "fulfill" {
            ctx.process_async(json!({
                "id": 7, "method": "Fetch.enable", "sessionId": popup,
                "params": {"patterns": [
                    {"urlPattern": "*/fulfill", "resourceType": "Document", "requestStage": "Request"},
                    {"urlPattern": "*/continue", "resourceType": "Document", "requestStage": "Response"}
                ]}
            }))
            .await;
            ctx.expect_result(7, json!({}), Some(&popup));
        }
        ctx.sent.clear();
        let id = 10 + index as u64 * 3;
        let url = format!("http://{addr}/{path}");
        ctx.process_async(json!({
            "id": id, "method": "Runtime.evaluate", "sessionId": opener,
            "params": {"expression": format!("window.open('{url}', 'report') === p")}
        }))
        .await;
        let reused = take_response_by_id(&mut ctx, id);
        assert_eq!(
            reused["result"]["result"]["value"], true,
            "{path}: {reused}"
        );
        if matches!(path, "fulfill" | "continue") {
            let pause = ctx
                .wait_for_scheduler_message("popup Fetch pause", |event| {
                    event["method"] == "Fetch.requestPaused"
                        && event["sessionId"] == popup
                        && event["params"]["request"]["url"] == url
                })
                .await;
            let method = if path == "fulfill" {
                "Fetch.fulfillRequest"
            } else {
                assert_eq!(pause["params"]["responseStatusCode"], 200);
                "Fetch.continueResponse"
            };
            ctx.process_and_wait_for_response_async(json!({
                "id": id + 1, "method": method, "sessionId": popup,
                "params": {
                    "requestId": pause["params"]["requestId"],
                    "responseCode": status.as_u16(),
                    "responsePhrase": status.canonical_reason().unwrap(),
                    "responseHeaders": [{"name": "Content-Type", "value": "text/html"}]
                }
            }))
            .await;
            ctx.expect_result(id + 1, json!({}), Some(&popup));
        }
        let response = ctx
            .wait_for_scheduler_message("popup no-content response", |event| {
                event["method"] == "Network.responseReceived"
                    && event["sessionId"] == popup
                    && event["params"]["response"]["url"] == url
            })
            .await;
        assert_eq!(response["params"]["response"]["status"], status.as_u16());
        let failed = ctx
            .wait_for_scheduler_message("popup navigation aborted", |event| {
                event["method"] == "Network.loadingFailed"
                    && event["sessionId"] == popup
                    && event["params"]["requestId"] == response["params"]["requestId"]
            })
            .await;
        assert_eq!(failed["params"]["errorText"], "net::ERR_ABORTED");
        assert_eq!(failed["params"]["canceled"], true);
        ctx.process_async(json!({
            "id": id + 2, "method": "Runtime.evaluate", "sessionId": opener,
            "params": {
                "expression": "[p.location.href, p.document === originalDocument, p.marker]",
                "returnByValue": true
            }
        }))
        .await;
        let retained = take_response_by_id(&mut ctx, id + 2);
        assert_eq!(
            retained["result"]["result"]["value"],
            json!([original_url, true, 73]),
            "{path}: {retained}"
        );
    }
    server.abort();
}
