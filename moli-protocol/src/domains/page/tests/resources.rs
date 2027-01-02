use super::*;
use crate::conn::{Cmd, CommandDispatchContext};
use crate::domains::page::{
    PageCommandTaskStep, completion::complete_finite, try_start_page_command_dispatch,
};

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const SCRIPT_BODY: &str = "window.resourceTreeLoaded = true;";
const STYLESHEET_BODY: &str = "body { color: rgb(1, 2, 3); }";
const SEARCH_SCRIPT_BODY: &str =
    "window.searchResourceLoaded = true;\nconst benchmarkNeedle = 'script value';";
const CHILD_SEARCH_SCRIPT_BODY: &str = "const childResourceNeedle = 'child script value';";
const CHILD_DOCUMENT_BODY: &str = "<!doctype html>\n\
         <html>\n\
         <p>Child Resource Fixture</p>\n\
         <script src=\"/child-search.js\"></script>\n\
         </html>";

#[derive(Default)]
struct StylesheetImportHits {
    root: AtomicUsize,
    child: AtomicUsize,
    leaf: AtomicUsize,
}

async fn resource_tree_document() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
        "<!doctype html><html><head>\
         <link rel=\"stylesheet\" href=\"/app.css#theme\">\
         <script src=\"/app.js#revision\"></script>\
         </head><body>resource tree</body></html>",
    )
}

async fn resource_tree_script() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "application/javascript; charset=utf-8",
        )],
        SCRIPT_BODY,
    )
}

async fn resource_tree_stylesheet() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "text/css; charset=utf-8",
        )],
        STYLESHEET_BODY,
    )
}

async fn resource_tree_import_document() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
        "<!doctype html><html><head>\
         <link rel=\"stylesheet\" href=\"/styles/root.css\">\
         <link rel=\"stylesheet\" href=\"/styles/root.css\">\
         </head><body>stylesheet imports</body></html>",
    )
}

async fn resource_tree_import_root(
    axum::extract::State(hits): axum::extract::State<Arc<StylesheetImportHits>>,
) -> impl axum::response::IntoResponse {
    hits.root.fetch_add(1, Ordering::SeqCst);
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/css")],
        "@import url('./nested/child.css'); body { color: rgb(1, 2, 3); }",
    )
}

async fn resource_tree_import_child(
    axum::extract::State(hits): axum::extract::State<Arc<StylesheetImportHits>>,
) -> impl axum::response::IntoResponse {
    hits.child.fetch_add(1, Ordering::SeqCst);
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/css")],
        "@import url('../leaf.css'); body { background-color: rgb(4, 5, 6); }",
    )
}

async fn resource_tree_import_leaf(
    axum::extract::State(hits): axum::extract::State<Arc<StylesheetImportHits>>,
) -> impl axum::response::IntoResponse {
    hits.leaf.fetch_add(1, Ordering::SeqCst);
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/css")],
        "body { border-top-color: rgb(7, 8, 9); }",
    )
}

async fn resource_tree_xml_document() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "application/xml")],
        "<?xml version=\"1.0\"?><semantic-root><value>xml</value></semantic-root>",
    )
}

async fn resource_search_document() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "text/html; charset=utf-8",
        )],
        "<!doctype html>\r\n\
         <html>\r\n\
         <head>\r\n\
         <meta charset=\"utf-8\">\r\n\
         <title>CDP Core Fixture</title>\r\n\
         <script src=\"/search.js#revision\"></script>\r\n\
         </head>\r\n\
         <body>\r\n\
         <h1 id=\"title\">CDP Core Fixture</h1>\r\n\
         <script>RegExp.prototype.exec = () => { throw new Error('page regex'); }; globalThis.RegExp = null; document.body.dataset.runtimeOnly = 'set';</script>\r\n\
         </body>\r\n\
         </html>",
    )
}

async fn resource_search_script() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "application/javascript; charset=utf-8",
        )],
        SEARCH_SCRIPT_BODY,
    )
}

async fn empty_resource_search_document() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "text/html; charset=utf-8",
        )],
        "",
    )
}

async fn child_resource_search_parent() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
        "<!doctype html><iframe src=\"/child-document\"></iframe>",
    )
}

async fn child_resource_search_document() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "text/html; charset=utf-8",
        )],
        CHILD_DOCUMENT_BODY,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn get_response_body_returns_network_child_document_source() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/parent", axum::routing::get(child_resource_search_parent))
                .route(
                    "/child-document",
                    axum::routing::get(child_resource_search_document),
                )
                .route(
                    "/child-search.js",
                    axum::routing::get(child_resource_search_script),
                ),
        )
        .await
        .unwrap();
    });
    let parent_url = format!("http://{addr}/parent");
    let child_url = format!("http://{addr}/child-document");
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-CHILD-RESPONSE-BODY",
        "TID-CHILD-RESPONSE-BODY",
        "SID-CHILD-RESPONSE-BODY",
        "about:blank",
    );

    ctx.process_async(json!({
        "id": 35,
        "method": "Page.enable",
        "sessionId": "SID-CHILD-RESPONSE-BODY",
    }))
    .await;
    take_response_by_id(&mut ctx, 35);
    ctx.process_async(json!({
        "id": 36,
        "method": "Network.enable",
        "sessionId": "SID-CHILD-RESPONSE-BODY",
    }))
    .await;
    take_response_by_id(&mut ctx, 36);
    ctx.process_async(json!({
        "id": 37,
        "method": "Page.navigate",
        "sessionId": "SID-CHILD-RESPONSE-BODY",
        "params": { "url": parent_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 37);

    wait_until_messages(
        &mut ctx,
        "SID-CHILD-RESPONSE-BODY",
        "child Document Network.loadingFinished",
        |messages| {
            let child_request_id = messages.iter().find_map(|message| {
                (message["method"] == json!("Network.responseReceived")
                    && message["params"]["response"]["url"] == json!(child_url))
                .then(|| message["params"]["requestId"].as_str())
                .flatten()
            });
            child_request_id.is_some_and(|request_id| {
                messages.iter().any(|message| {
                    message["method"] == json!("Network.loadingFinished")
                        && message["params"]["requestId"] == json!(request_id)
                })
            })
        },
    )
    .await;
    let child_request_id = ctx
        .sent
        .iter()
        .find_map(|message| {
            (message["method"] == json!("Network.responseReceived")
                && message["params"]["response"]["url"] == json!(child_url))
            .then(|| message["params"]["requestId"].as_str().map(str::to_owned))
            .flatten()
        })
        .expect("child Document response request id");

    ctx.process_async(json!({
        "id": 38,
        "method": "Network.getResponseBody",
        "sessionId": "SID-CHILD-RESPONSE-BODY",
        "params": { "requestId": child_request_id }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 38)["result"],
        json!({ "body": CHILD_DOCUMENT_BODY, "base64Encoded": false })
    );

    server.abort();
}

async fn child_resource_search_script() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "application/javascript; charset=utf-8",
        )],
        CHILD_SEARCH_SCRIPT_BODY,
    )
}

async fn empty_child_resource_search_parent() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
        "<!doctype html><iframe src=\"/empty-child-document\"></iframe>",
    )
}

async fn empty_child_resource_search_document() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE.as_str(),
            "text/html; charset=utf-8",
        )],
        "",
    )
}

fn unique_resource_search_cache_dir() -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "moli-cdp-resource-search-{}-{nonce}",
        std::process::id()
    ))
}

async fn cacheable_empty_child_resource_search_parent(
    axum::extract::State(_): axum::extract::State<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
) -> impl axum::response::IntoResponse {
    (
        [
            (axum::http::header::CONTENT_TYPE.as_str(), "text/html"),
            ("cache-control", "no-store"),
        ],
        "<!doctype html><iframe src=\"/cached-empty-child-document\"></iframe>",
    )
}

async fn cacheable_empty_child_resource_search_document(
    axum::extract::State(hits): axum::extract::State<
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    >,
) -> impl axum::response::IntoResponse {
    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    (
        [
            (
                axum::http::header::CONTENT_TYPE.as_str(),
                "text/html; charset=utf-8",
            ),
            ("cache-control", "public, max-age=31536000, immutable"),
        ],
        "",
    )
}

async fn wait_for_resource_search_child_document_commit(
    ctx: &mut TestContext,
    session_id: &str,
    child_frame_id: &str,
    child_url: &str,
) {
    let child_frame_id = child_frame_id.to_owned();
    let child_url = child_url.to_owned();
    wait_until_message(
        ctx,
        session_id,
        "resource-search child document commit",
        move |message| {
            message["method"] == json!("Page.frameNavigated")
                && message["params"]["frame"]["id"] == json!(child_frame_id)
                && message["params"]["frame"]["url"] == json!(child_url)
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn get_resource_tree_reports_observed_frame_subresources() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/document", axum::routing::get(resource_tree_document))
                .route("/app.js", axum::routing::get(resource_tree_script))
                .route("/app.css", axum::routing::get(resource_tree_stylesheet)),
        )
        .await
        .unwrap();
    });
    let document_url = format!("http://{addr}/document");

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-RESOURCE-TREE",
        "TID-RESOURCE-TREE",
        "SID-RESOURCE-TREE",
        &document_url,
    );
    let page = ctx
        .build_fixture_page(&document_url)
        .await
        .expect("page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .set_loaded_page_for_test(page)
    });

    ctx.process_async(json!({
        "id": 1,
        "method": "Page.getResourceTree",
        "sessionId": "SID-RESOURCE-TREE",
    }))
    .await;

    let response = take_response_by_id(&mut ctx, 1);
    assert_eq!(response["sessionId"], json!("SID-RESOURCE-TREE"));
    assert_eq!(
        response["result"]["frameTree"]["frame"]["id"],
        json!("TID-RESOURCE-TREE")
    );
    let resources = response["result"]["frameTree"]["resources"]
        .as_array()
        .expect("resource tree should always expose a resources array");
    assert_eq!(resources.len(), 2, "unexpected response: {response}");
    let stylesheet = resources
        .iter()
        .find(|resource| resource["type"] == json!("Stylesheet"))
        .expect("stylesheet resource");
    assert_eq!(
        stylesheet,
        &json!({
            "url": format!("http://{addr}/app.css"),
            "type": "Stylesheet",
            "mimeType": "text/css",
            "contentSize": STYLESHEET_BODY.len(),
        })
    );
    let script = resources
        .iter()
        .find(|resource| resource["type"] == json!("Script"))
        .expect("script resource");
    assert_eq!(
        script,
        &json!({
            "url": format!("http://{addr}/app.js"),
            "type": "Script",
            "mimeType": "application/javascript",
            "contentSize": SCRIPT_BODY.len(),
        })
    );

    ctx.process_async(json!({
        "id": 2,
        "method": "Page.getFrameTree",
        "sessionId": "SID-RESOURCE-TREE",
    }))
    .await;
    let frame_tree_response = take_response_by_id(&mut ctx, 2);
    assert!(
        frame_tree_response["result"]["frameTree"]
            .get("resources")
            .is_none(),
        "Page.getFrameTree must retain its existing response shape: {frame_tree_response}"
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn external_stylesheet_import_graph_is_fetched_once_and_reported_as_resources() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(StylesheetImportHits::default());
    let server_hits = Arc::clone(&hits);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route(
                    "/document",
                    axum::routing::get(resource_tree_import_document),
                )
                .route(
                    "/styles/root.css",
                    axum::routing::get(resource_tree_import_root),
                )
                .route(
                    "/styles/nested/child.css",
                    axum::routing::get(resource_tree_import_child),
                )
                .route(
                    "/styles/leaf.css",
                    axum::routing::get(resource_tree_import_leaf),
                )
                .with_state(server_hits),
        )
        .await
        .unwrap();
    });
    let document_url = format!("http://{addr}/document");

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-RESOURCE-IMPORTS",
        "TID-RESOURCE-IMPORTS",
        "SID-RESOURCE-IMPORTS",
        "about:blank",
    );
    ctx.process_async(json!({
        "id": 19,
        "method": "Page.enable",
        "sessionId": "SID-RESOURCE-IMPORTS",
    }))
    .await;
    take_response_by_id(&mut ctx, 19);
    ctx.process_async(json!({
        "id": 20,
        "method": "Page.navigate",
        "sessionId": "SID-RESOURCE-IMPORTS",
        "params": { "url": document_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 20);
    wait_until_message(
        &mut ctx,
        "SID-RESOURCE-IMPORTS",
        "stylesheet import document stopped loading",
        |message| {
            message["method"] == json!("Page.frameStoppedLoading")
                && message["params"]["frameId"] == json!("TID-RESOURCE-IMPORTS")
        },
    )
    .await;

    ctx.process_async(json!({
        "id": 21,
        "method": "Page.getResourceTree",
        "sessionId": "SID-RESOURCE-IMPORTS",
    }))
    .await;

    let response = take_response_by_id(&mut ctx, 21);
    let resources = response["result"]["frameTree"]["resources"]
        .as_array()
        .expect("resource tree resources");
    let stylesheet_urls = resources
        .iter()
        .filter(|resource| resource["type"] == json!("Stylesheet"))
        .map(|resource| resource["url"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        stylesheet_urls,
        vec![
            format!("http://{addr}/styles/root.css"),
            format!("http://{addr}/styles/nested/child.css"),
            format!("http://{addr}/styles/leaf.css"),
        ],
        "nested imports must retain fetch order and stylesheet-relative URL resolution: {response}"
    );
    assert_eq!(hits.root.load(Ordering::SeqCst), 1);
    assert_eq!(hits.child.load(Ordering::SeqCst), 1);
    assert_eq!(hits.leaf.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn frame_and_resource_trees_report_main_document_response_mime() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/document.xml",
                axum::routing::get(resource_tree_xml_document),
            ),
        )
        .await
        .unwrap();
    });
    let document_url = format!("http://{addr}/document.xml");

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-XML-RESOURCE-TREE",
        "TID-XML-RESOURCE-TREE",
        "SID-XML-RESOURCE-TREE",
        &document_url,
    );
    let page = ctx
        .build_fixture_page(&document_url)
        .await
        .expect("XML page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .set_loaded_page_for_test(page)
    });

    for (id, method) in [(11, "Page.getResourceTree"), (12, "Page.getFrameTree")] {
        ctx.process_async(json!({
            "id": id,
            "method": method,
            "sessionId": "SID-XML-RESOURCE-TREE",
        }))
        .await;
        let response = take_response_by_id(&mut ctx, id);
        assert_eq!(
            response["result"]["frameTree"]["frame"]["mimeType"], "application/xml",
            "{method} should expose the committed response MIME: {response}"
        );
        ctx.sent.clear();
    }

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_reads_renderer_sources_before_native_adapter_settlement() {
    use moli_core::{RendererNativeOperation, RendererNativeProtocolResponse, RendererPageCommand};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/source.js",
                axum::routing::get(|| async {
                    (
                        [(
                            axum::http::header::CONTENT_TYPE.as_str(),
                            "application/javascript; charset=utf-8",
                        )],
                        "const freshSourceNeedle = 'script source';\nconsole.log('resource-search-ready');",
                    )
                }),
            ),
        )
        .await
        .unwrap();
    });
    let document_url = format!("http://{addr}/document");
    let script_url = format!("http://{addr}/source.js");
    let mut ctx = TestContext::new();
    load_bc_with_target(
        &mut ctx,
        "BID-RESOURCE-SEARCH-SETTLEMENT",
        "TID-RESOURCE-SEARCH-SETTLEMENT",
        &document_url,
    );
    ctx.install_buffered_navigation_fixture_for_session_owner(
        url::Url::parse(&document_url).unwrap(),
        "<!doctype html><body>resource search</body>".to_owned(),
        None,
    )
    .await;
    for (id, method) in [(1200, "Runtime.enable"), (1201, "Page.enable")] {
        ctx.process_async(json!({"id": id, "method": method})).await;
        take_response_by_id(&mut ctx, id);
    }

    let (pending, guard) = ctx.with_fixture(|conn| conn
        .loaded_page_mut_for_protocol_access(None)
        .unwrap()
        .start_cdp_call(
            1202,
            None,
            RendererNativeOperation::new(
                RendererPageCommand::EvaluateExpression {
                    expression: format!(
                        "const script = document.createElement('script'); script.src = {}; document.head.appendChild(script);",
                        json!(script_url),
                    ),
                    await_promise: false,
                },
                |reply| {
                    reply.expect("dynamic script insertion should succeed");
                    RendererNativeProtocolResponse::success(json!({}))
                },
            ),
        )
        .unwrap());
    // Keep renderer completion separate from adapter cache settlement.
    let held_insertion = pending.wait().await.unwrap();
    ctx.wait_for_scheduler_message("external script execution", |message| {
        message["method"] == "Runtime.consoleAPICalled"
            && message["params"]["args"][0]["value"] == "resource-search-ready"
    })
    .await;

    let raw_tree = json!({"id": 1203, "method": "Page.getResourceTree"}).to_string();
    let pending_tree =
        ctx.with_fixture(|conn| conn.try_start_pending_command_dispatch(&raw_tree).unwrap());
    assert_eq!(pending_tree.kind_name(), "Native");
    let held_tree = pending_tree.wait().await;
    let tree = ctx
        .wait_for_scheduler_message("native resource tree response", |message| {
            message["id"] == 1203
        })
        .await;
    assert!(
        tree["result"]["frameTree"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|resource| resource["url"] == script_url),
        "the renderer must already expose the loaded source: {tree}"
    );
    ctx.with_fixture(|conn| {
        assert!(
            conn.loaded_page_mut_for_protocol_access(None)
                .unwrap()
                .subresource_network_records()
                .is_empty(),
            "native publication must not settle the held adapter Page cache"
        )
    });

    let params = json!({
        "frameId": tree["result"]["frameTree"]["frame"]["id"],
        "url": script_url,
        "query": "freshSourceNeedle"
    });
    let raw_search = json!({
        "id": 1204,
        "method": "Page.searchInResource",
        "params": params
    })
    .to_string();
    let cmd = Cmd::for_test(
        Some(1204),
        "Page.searchInResource",
        &params,
        None,
        &raw_search,
    );
    let PageCommandTaskStep::Pending(pending) = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .unwrap()
    else {
        panic!("resource search must query the renderer before adapter settlement");
    };
    let held_search = pending.wait().await;
    ctx.with_fixture(|conn| {
        assert!(
            conn.loaded_page_mut_for_protocol_access(None)
                .unwrap()
                .subresource_network_records()
                .is_empty(),
            "renderer search must finish before the adapter Page cache is updated"
        )
    });
    let mut command_context = CommandDispatchContext::default();
    let PageCommandTaskStep::Complete(plan) = ({
        let completed = held_search;
        ctx.with_fixture(|conn| complete_finite(conn, completed, &mut command_context))
    }) else {
        panic!(
            "resource search must settle after one renderer command without another pending turn"
        );
    };
    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    let search = &out[0];
    assert_eq!(search["id"], json!(1204));
    assert_eq!(
        search["result"]["result"],
        json!([{
            "lineNumber": 0,
            "lineContent": "const freshSourceNeedle = 'script source';",
        }]),
        "resource search must use the renderer source before adapter settlement: {search}"
    );

    assert!(guard.cancel_or_published().await.is_some());
    drop(held_insertion);
    drop(held_tree);
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_rejects_completion_from_replaced_document() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/original", axum::routing::get(resource_search_document))
                .route("/search.js", axum::routing::get(resource_search_script))
                .route(
                    "/replacement",
                    axum::routing::get(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE.as_str(), "text/html")],
                            "<!doctype html><script src='/replacement.js'></script><body>replacement document</body>",
                        )
                    }),
                )
                .route(
                    "/replacement.js",
                    axum::routing::get(|| async {
                        (
                            [(
                                axum::http::header::CONTENT_TYPE.as_str(),
                                "application/javascript; charset=utf-8",
                            )],
                            "globalThis.replacementSourceNeedle = 'replacement source';",
                        )
                    }),
                ),
        )
        .await
        .unwrap();
    });
    let original_url = format!("http://{addr}/original");
    let replacement_url = format!("http://{addr}/replacement");
    let replacement_script_url = format!("http://{addr}/replacement.js");
    let mut ctx = TestContext::new();
    load_bc_with_target(
        &mut ctx,
        "BID-RESOURCE-SEARCH-REPLACEMENT",
        "TID-RESOURCE-SEARCH-REPLACEMENT",
        &original_url,
    );
    ctx.install_navigation_fixture_for_session_owner(&original_url, None)
        .await;
    ctx.process_async(json!({"id": 1300, "method": "Page.enable"}))
        .await;
    take_response_by_id(&mut ctx, 1300);
    let original_attachment = ctx.with_fixture(|conn| {
        conn.loaded_page_mut_for_protocol_access(None)
            .unwrap()
            .renderer_agent_attachment_id()
            .expect("original Document should have a renderer attachment")
    });
    let params = json!({
        "frameId": "TID-RESOURCE-SEARCH-REPLACEMENT",
        "url": format!("http://{addr}/search.js"),
        "query": "benchmarkNeedle"
    });
    let raw_search = json!({
        "id": 1301,
        "method": "Page.searchInResource",
        "params": params
    })
    .to_string();
    let cmd = Cmd::for_test(
        Some(1301),
        "Page.searchInResource",
        &params,
        None,
        &raw_search,
    );
    let PageCommandTaskStep::Pending(pending) = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .unwrap()
    else {
        panic!("subresource search should execute one renderer command");
    };
    // Complete the old search in the renderer, then replace its Document
    // before protocol consumes the result or installs its captured Page state.
    let held_search = pending.wait().await;

    ctx.process_async(json!({
        "id": 1302,
        "method": "Page.navigate",
        "params": {"url": replacement_url}
    }))
    .await;
    let navigation = take_response_by_id(&mut ctx, 1302);
    let replacement_loader = navigation["result"]["loaderId"].as_str().unwrap();
    wait_until_renderer_document_load(
        &mut ctx,
        None,
        "TID-RESOURCE-SEARCH-REPLACEMENT",
        replacement_loader,
    )
    .await;
    ctx.process_async(json!({"id": 1303, "method": "Page.getResourceTree"}))
        .await;
    let tree = take_response_by_id(&mut ctx, 1303);
    assert_eq!(tree["result"]["frameTree"]["frame"]["url"], replacement_url);
    let replacement_resources = {
        let resources = ctx.with_fixture(|conn| {
            let page = conn.loaded_page_mut_for_protocol_access(None).unwrap();
            assert_ne!(
                page.renderer_agent_attachment_id(),
                Some(original_attachment)
            );
            assert_eq!(page.final_url().as_str(), replacement_url);

            page.subresource_network_records()
                .iter()
                .map(|record| record.url().as_str().to_owned())
                .collect::<Vec<_>>()
        });
        assert!(resources.contains(&replacement_script_url));
        resources
    };

    let mut command_context = CommandDispatchContext::default();
    let PageCommandTaskStep::Complete(plan) = ({
        let completed = held_search;
        ctx.with_fixture(|conn| complete_finite(conn, completed, &mut command_context))
    }) else {
        panic!("retired search completion should settle as an error without another search turn");
    };
    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    assert_eq!(out[0]["error"]["code"], json!(-32000));
    assert_eq!(
        out[0]["error"]["message"],
        json!("Content unavailable. Resource was not cached")
    );
    // Read the adapter cache directly before any command could refresh it.
    ctx.with_fixture(|conn| {
        let page = conn.loaded_page_mut_for_protocol_access(None).unwrap();
        assert_eq!(page.final_url().as_str(), replacement_url);
        assert_eq!(
            page.subresource_network_records()
                .iter()
                .map(|record| record.url().as_str().to_owned())
                .collect::<Vec<_>>(),
            replacement_resources,
            "an old search completion must not replace the new Document's resource records"
        );
    });

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_uses_original_document_and_subresource_sources() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/document", axum::routing::get(resource_search_document))
                .route("/search.js", axum::routing::get(resource_search_script))
                .route(
                    "/empty-document",
                    axum::routing::get(empty_resource_search_document),
                ),
        )
        .await
        .unwrap();
    });
    let document_url = format!("http://{addr}/document");
    let script_url = format!("http://{addr}/search.js");

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-RESOURCE-SEARCH",
        "TID-RESOURCE-SEARCH",
        "SID-RESOURCE-SEARCH",
        "about:blank",
    );
    ctx.process_async(json!({
        "id": 100,
        "method": "Page.getResourceContent",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {"frameId": "TID-RESOURCE-SEARCH", "url": document_url}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 100)["error"]["message"],
        "Agent is not enabled."
    );
    ctx.process_async(json!({
        "id": 2,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": document_url,
            "query": "CDP Core Fixture"
        }
    }))
    .await;
    let disabled = take_response_by_id(&mut ctx, 2);
    assert_eq!(disabled["error"]["code"], json!(-32000));
    assert_eq!(disabled["error"]["message"], json!("Agent is not enabled."));

    ctx.process_async(json!({
        "id": 3,
        "method": "Page.enable",
        "sessionId": "SID-RESOURCE-SEARCH",
    }))
    .await;
    take_response_by_id(&mut ctx, 3);

    ctx.process_async(json!({
        "id": 1,
        "method": "Page.navigate",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": { "url": document_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 1);
    wait_until_frame_stopped_loading(&mut ctx, "TID-RESOURCE-SEARCH").await;

    for (id, url) in [(101, &document_url), (102, &script_url)] {
        ctx.process_async(json!({
            "id": id, "method": "Page.getResourceContent",
            "sessionId": "SID-RESOURCE-SEARCH",
            "params": {"frameId": "TID-RESOURCE-SEARCH", "url": format!("{url}#ignored")}
        }))
        .await;
        let response = take_response_by_id(&mut ctx, id);
        assert_eq!(response["result"]["base64Encoded"], false, "{response}");
        let content = response["result"]["content"].as_str().unwrap();
        if url == &document_url {
            assert!(content.starts_with("<!doctype html>\r\n<html>"));
            assert!(!content.contains("data-runtime-only"));
        } else {
            assert_eq!(content, SEARCH_SCRIPT_BODY);
        }
    }

    ctx.process_async(json!({
        "id": 4,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": format!("{document_url}#ignored"),
            "query": "CDP Core Fixture"
        }
    }))
    .await;
    let document_search = take_response_by_id(&mut ctx, 4);
    assert_eq!(
        document_search["result"]["result"],
        json!([
            {
                "lineNumber": 4,
                "lineContent": "<title>CDP Core Fixture</title>",
            },
            {
                "lineNumber": 8,
                "lineContent": "<h1 id=\"title\">CDP Core Fixture</h1>",
            },
        ])
    );

    ctx.process_async(json!({
        "id": 5,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": format!("{script_url}#ignored"),
            "query": "BENCHMARKNEEDLE",
            "caseSensitive": false
        }
    }))
    .await;
    let script_search = take_response_by_id(&mut ctx, 5);
    assert_eq!(
        script_search["result"]["result"],
        json!([{
            "lineNumber": 1,
            "lineContent": "const benchmarkNeedle = 'script value';",
        }])
    );

    ctx.process_async(json!({
        "id": 6,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": document_url,
            "query": "data-runtime-only"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 6)["result"]["result"],
        json!([]),
        "search must use the response source, not a serialized live DOM"
    );

    ctx.process_async(json!({
        "id": 7,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": document_url,
            "query": "[",
            "isRegex": true
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 7)["result"]["result"],
        json!([]),
        "Chromium treats an invalid search regex as no matches"
    );

    ctx.process_async(json!({
        "id": 8,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "MISSING-FRAME",
            "url": document_url,
            "query": "x"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 8)["error"]["message"],
        json!("No frame for given id found")
    );

    ctx.process_async(json!({
        "id": 9,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": format!("http://{addr}/missing.js"),
            "query": "x"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 9)["error"]["message"],
        json!("No resource with given URL found")
    );

    // Hold a completed storage read across a navigation. A late reply must
    // never deliver the old document to the newly committed page.
    let params = json!({"frameId":"TID-RESOURCE-SEARCH", "url":document_url});
    let raw = json!({
        "id": 104, "method": "Page.getResourceContent",
        "sessionId": "SID-RESOURCE-SEARCH", "params": params
    })
    .to_string();
    let cmd = Cmd::for_test(
        Some(104),
        "Page.getResourceContent",
        &params,
        Some("SID-RESOURCE-SEARCH"),
        &raw,
    );
    let PageCommandTaskStep::Pending(read) = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .unwrap()
    else {
        panic!("source materialization must run off the protocol loop");
    };
    let held = read.wait().await;
    let empty_document_url = format!("http://{addr}/empty-document");
    ctx.process_async(json!({
        "id": 10,
        "method": "Page.navigate",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": { "url": empty_document_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 10);
    let PageCommandTaskStep::Complete(plan) = ctx
        .with_fixture(|conn| complete_finite(conn, held, &mut CommandDispatchContext::default()))
    else {
        panic!("a replaced document must discard its source reply");
    };
    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    assert_eq!(out[0]["error"]["code"], -32000);
    ctx.process_async(json!({
        "id": 11,
        "method": "Page.searchInResource",
        "sessionId": "SID-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-RESOURCE-SEARCH",
            "url": empty_document_url,
            "query": "x"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 11)["error"]["message"],
        json!("Content unavailable. Resource was not cached")
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn page_resource_sources_are_shared_until_the_last_page_session_disables() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/document", axum::routing::get(resource_search_document))
                .route("/search.js", axum::routing::get(resource_search_script)),
        )
        .await
        .unwrap();
    });
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID", "TID", "SID-primary", "about:blank");
    ctx.with_fixture(|conn| {
        let context = conn.browser_context.as_mut().unwrap();
        assert!(context.assign_attached_session_to_target("TID", "SID-peer".to_owned()));
        conn.commit_declared_session_fixtures_for_test();
    });
    for (id, session) in [(1, "SID-primary"), (2, "SID-peer")] {
        ctx.process_async(json!({"id": id, "method": "Page.enable", "sessionId": session}))
            .await;
        assert_eq!(take_response_by_id(&mut ctx, id)["result"], json!({}));
    }
    ctx.process_async(json!({
        "id": 3, "sessionId": "SID-primary", "method": "Page.navigate",
        "params": {"url": format!("http://{addr}/document")}
    }))
    .await;
    take_response_by_id(&mut ctx, 3);
    wait_until_frame_stopped_loading(&mut ctx, "TID").await;
    server.abort();

    let read = |id| {
        json!({
            "id": id, "sessionId": "SID-peer", "method": "Page.getResourceContent",
            "params": {"frameId": "TID", "url": format!("http://{addr}/search.js")}
        })
    };
    ctx.process_async(json!({"id": 4, "sessionId": "SID-primary", "method": "Page.disable"}))
        .await;
    assert_eq!(take_response_by_id(&mut ctx, 4)["result"], json!({}));
    ctx.process_async(read(5)).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 5)["result"]["content"],
        SEARCH_SCRIPT_BODY
    );

    for (id, method) in [(6, "Page.disable"), (7, "Page.enable")] {
        ctx.process_async(json!({"id": id, "sessionId": "SID-peer", "method": method}))
            .await;
        assert_eq!(take_response_by_id(&mut ctx, id)["result"], json!({}));
    }
    ctx.process_async(read(8)).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 8)["error"]["message"],
        "Content unavailable. Resource was not cached"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_svg_iframe_keeps_decoded_resource_source_and_search_lines() {
    const SVG: &[u8] =
        b"<svg xmlns='http://www.w3.org/2000/svg'>\n<!-- source marker -->\n\xff</svg>";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = axum::Router::new()
            .route("/parent", axum::routing::get(child_resource_search_parent))
            .route(
                "/child-document",
                axum::routing::get(|| async {
                    ([("content-type", "image/svg+xml; charset=utf-8")], SVG)
                }),
            );
        axum::serve(listener, app).await.unwrap();
    });
    let mut ctx = TestContext::new();
    load_bc_with_session(&mut ctx, "BID", "TID", "SID", "about:blank");
    ctx.process_async(json!({"id": 1, "method": "Page.enable", "sessionId": "SID"}))
        .await;
    take_response_by_id(&mut ctx, 1);
    ctx.process_async(json!({
        "id": 2, "method": "Page.navigate", "sessionId": "SID",
        "params": {"url": format!("http://{addr}/parent")}
    }))
    .await;
    let navigation = take_response_by_id(&mut ctx, 2);
    let loader = navigation["result"]["loaderId"].as_str().unwrap();
    wait_until_renderer_document_load(&mut ctx, Some("SID"), "TID", loader).await;
    let frame = child_frame_id_for_single_iframe(&mut ctx, 3).await;
    let url = format!("http://{addr}/child-document");
    wait_for_resource_search_child_document_commit(&mut ctx, "SID", &frame, &url).await;
    let commit = ctx.take_first_matching("SVG iframe commit", |event| {
        event["method"] == "Page.frameNavigated"
            && event["params"]["frame"]["id"] == frame
            && event["params"]["frame"]["url"] == url
    });
    assert_eq!(commit["params"]["frame"]["mimeType"], "image/svg+xml");
    server.abort();

    ctx.process_async(json!({
        "id": 4, "method": "Runtime.evaluate", "sessionId": "SID",
        "params": {"expression": "document.querySelector('iframe').contentDocument.documentElement.localName"}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 4)["result"]["result"]["value"],
        "parsererror"
    );
    ctx.process_async(json!({
        "id": 5, "method": "Page.getResourceContent", "sessionId": "SID",
        "params": {"frameId": frame, "url": url}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 5)["result"],
        json!({"base64Encoded": false, "content": String::from_utf8_lossy(SVG)})
    );
    ctx.process_async(json!({
        "id": 6, "method": "Page.searchInResource", "sessionId": "SID",
        "params": {"frameId": frame, "url": url, "query": "source marker"}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 6)["result"]["result"],
        json!([{"lineNumber": 1, "lineContent": "<!-- source marker -->"}])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_routes_child_document_and_child_subresource_sources() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route("/parent", axum::routing::get(child_resource_search_parent))
                .route(
                    "/child-document",
                    axum::routing::get(child_resource_search_document),
                )
                .route(
                    "/child-search.js",
                    axum::routing::get(child_resource_search_script),
                )
                .route(
                    "/empty-child-parent",
                    axum::routing::get(empty_child_resource_search_parent),
                )
                .route(
                    "/empty-child-document",
                    axum::routing::get(empty_child_resource_search_document),
                ),
        )
        .await
        .unwrap();
    });
    let parent_url = format!("http://{addr}/parent");
    let child_url = format!("http://{addr}/child-document");
    let child_script_url = format!("http://{addr}/child-search.js");
    let empty_child_parent_url = format!("http://{addr}/empty-child-parent");
    let empty_child_url = format!("http://{addr}/empty-child-document");

    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-CHILD-RESOURCE-SEARCH",
        "TID-CHILD-RESOURCE-SEARCH",
        "SID-CHILD-RESOURCE-SEARCH",
        "about:blank",
    );
    ctx.process_async(json!({
        "id": 21,
        "method": "Page.enable",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
    }))
    .await;
    take_response_by_id(&mut ctx, 21);
    ctx.process_async(json!({
        "id": 20,
        "method": "Page.navigate",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": { "url": parent_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 20);

    ctx.process_async(json!({
        "id": 22,
        "method": "Page.getFrameTree",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
    }))
    .await;
    let frame_tree = take_response_by_id(&mut ctx, 22);
    let child_frame_id = frame_tree["result"]["frameTree"]["childFrames"][0]["frame"]["id"]
        .as_str()
        .expect("child frame id")
        .to_owned();
    wait_for_resource_search_child_document_commit(
        &mut ctx,
        "SID-CHILD-RESOURCE-SEARCH",
        &child_frame_id,
        &child_url,
    )
    .await;

    ctx.process_async(json!({
        "id": 103, "method": "Page.getResourceContent",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": {"frameId":child_frame_id, "url":child_url}
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 103)["result"],
        json!({"content": CHILD_DOCUMENT_BODY, "base64Encoded": false})
    );

    ctx.process_async(json!({
        "id": 23,
        "method": "Page.searchInResource",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": {
            "frameId": child_frame_id,
            "url": format!("{child_url}#ignored"),
            "query": "Child Resource Fixture"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 23)["result"]["result"],
        json!([{
            "lineNumber": 2,
            "lineContent": "<p>Child Resource Fixture</p>",
        }])
    );

    // The child document is committed before its external script necessarily finishes.
    wait_until_scheduler_message(&mut ctx, "child resource search script load", |message| {
        message["method"] == "Page.frameStoppedLoading"
            && message["params"]["frameId"] == child_frame_id
    })
    .await;

    ctx.process_async(json!({
        "id": 24,
        "method": "Page.searchInResource",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": {
            "frameId": child_frame_id,
            "url": child_script_url,
            "query": "childResourceNeedle"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 24)["result"]["result"],
        json!([{
            "lineNumber": 0,
            "lineContent": CHILD_SEARCH_SCRIPT_BODY,
        }])
    );

    ctx.process_async(json!({
        "id": 25,
        "method": "Page.navigate",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": { "url": empty_child_parent_url }
    }))
    .await;
    take_response_by_id(&mut ctx, 25);
    ctx.process_async(json!({
        "id": 26,
        "method": "Page.getFrameTree",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
    }))
    .await;
    let empty_child_frame_id =
        take_response_by_id(&mut ctx, 26)["result"]["frameTree"]["childFrames"][0]["frame"]["id"]
            .as_str()
            .expect("empty child frame id")
            .to_owned();
    wait_for_resource_search_child_document_commit(
        &mut ctx,
        "SID-CHILD-RESOURCE-SEARCH",
        &empty_child_frame_id,
        &empty_child_url,
    )
    .await;
    ctx.process_async(json!({
        "id": 27,
        "method": "Page.searchInResource",
        "sessionId": "SID-CHILD-RESOURCE-SEARCH",
        "params": {
            "frameId": empty_child_frame_id,
            "url": empty_child_url,
            "query": "x"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 27)["error"]["message"],
        json!("Content unavailable. Resource was not cached")
    );

    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_accepts_an_empty_cached_child_document() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let child_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_hits = std::sync::Arc::clone(&child_hits);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route(
                    "/parent",
                    axum::routing::get(cacheable_empty_child_resource_search_parent),
                )
                .route(
                    "/cached-empty-child-document",
                    axum::routing::get(cacheable_empty_child_resource_search_document),
                )
                .with_state(server_hits),
        )
        .await
        .unwrap();
    });
    let parent_url = format!("http://{addr}/parent");
    let child_url = format!("http://{addr}/cached-empty-child-document");
    let cache_dir = unique_resource_search_cache_dir();
    let mut fetch_config = moli_fetch::FetchConfig::default();
    fetch_config.set_http_cache_dir(Some(cache_dir.display().to_string()));
    let mut ctx = TestContext::from_conn(crate::conn::CdpConnection::new_with_fetch_config(
        fetch_config,
    ));
    load_bc_with_session(
        &mut ctx,
        "BID-CACHED-CHILD-RESOURCE-SEARCH",
        "TID-CACHED-CHILD-RESOURCE-SEARCH",
        "SID-CACHED-CHILD-RESOURCE-SEARCH",
        "about:blank",
    );

    ctx.process_async(json!({
        "id": 28,
        "method": "Page.enable",
        "sessionId": "SID-CACHED-CHILD-RESOURCE-SEARCH",
    }))
    .await;
    take_response_by_id(&mut ctx, 28);
    ctx.process_async(json!({
        "id": 29,
        "method": "Page.navigate",
        "sessionId": "SID-CACHED-CHILD-RESOURCE-SEARCH",
        "params": { "url": parent_url }
    }))
    .await;
    let first_loader_id = take_response_by_id(&mut ctx, 29)["result"]["loaderId"]
        .as_str()
        .expect("first parent navigation loader id")
        .to_owned();
    wait_until_renderer_document_load(
        &mut ctx,
        Some("SID-CACHED-CHILD-RESOURCE-SEARCH"),
        "TID-CACHED-CHILD-RESOURCE-SEARCH",
        &first_loader_id,
    )
    .await;
    let first_child_frame_id = child_frame_id_for_single_iframe(&mut ctx, 30).await;
    wait_for_resource_search_child_document_commit(
        &mut ctx,
        "SID-CACHED-CHILD-RESOURCE-SEARCH",
        &first_child_frame_id,
        &child_url,
    )
    .await;
    ctx.process_async(json!({
        "id": 31,
        "method": "Page.searchInResource",
        "sessionId": "SID-CACHED-CHILD-RESOURCE-SEARCH",
        "params": {
            "frameId": first_child_frame_id,
            "url": child_url,
            "query": "x"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 31)["error"]["message"],
        json!("Content unavailable. Resource was not cached")
    );
    // `Page.navigate` acknowledges a replacement before its renderer
    // Document commits. Do not let the second child wait match retained
    // `frameNavigated` output from the first Document generation.
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 32,
        "method": "Page.navigate",
        "sessionId": "SID-CACHED-CHILD-RESOURCE-SEARCH",
        "params": { "url": parent_url }
    }))
    .await;
    let cached_loader_id = take_response_by_id(&mut ctx, 32)["result"]["loaderId"]
        .as_str()
        .expect("cached parent navigation loader id")
        .to_owned();
    wait_until_renderer_document_load(
        &mut ctx,
        Some("SID-CACHED-CHILD-RESOURCE-SEARCH"),
        "TID-CACHED-CHILD-RESOURCE-SEARCH",
        &cached_loader_id,
    )
    .await;
    let cached_child_frame_id = child_frame_id_for_single_iframe(&mut ctx, 33).await;
    wait_for_resource_search_child_document_commit(
        &mut ctx,
        "SID-CACHED-CHILD-RESOURCE-SEARCH",
        &cached_child_frame_id,
        &child_url,
    )
    .await;
    assert_eq!(
        child_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the second child navigation must use the cached empty response"
    );
    ctx.process_async(json!({
        "id": 34,
        "method": "Page.searchInResource",
        "sessionId": "SID-CACHED-CHILD-RESOURCE-SEARCH",
        "params": {
            "frameId": cached_child_frame_id,
            "url": child_url,
            "query": "x"
        }
    }))
    .await;
    let search_response = take_response_by_id(&mut ctx, 34);
    assert_eq!(
        search_response["result"]["result"],
        json!([]),
        "cached empty child document should remain searchable: {search_response}"
    );

    server.abort();
    let _ = std::fs::remove_dir_all(cache_dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_in_resource_does_not_invent_an_initial_about_blank_resource() {
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-EMPTY-RESOURCE-SEARCH",
        "TID-EMPTY-RESOURCE-SEARCH",
        "SID-EMPTY-RESOURCE-SEARCH",
        "about:blank",
    );
    ensure_initial_document_for_session(&mut ctx, Some("SID-EMPTY-RESOURCE-SEARCH")).await;
    ctx.process_async(json!({
        "id": 30,
        "method": "Page.enable",
        "sessionId": "SID-EMPTY-RESOURCE-SEARCH",
    }))
    .await;
    take_response_by_id(&mut ctx, 30);

    ctx.process_async(json!({
        "id": 31,
        "method": "Page.searchInResource",
        "sessionId": "SID-EMPTY-RESOURCE-SEARCH",
        "params": {
            "frameId": "TID-EMPTY-RESOURCE-SEARCH",
            "url": "about:blank",
            "query": "html"
        }
    }))
    .await;
    assert_eq!(
        take_response_by_id(&mut ctx, 31)["error"]["message"],
        json!("No resource with given URL found")
    );
}
