use super::*;
use crate::conn::{CdpConnection, CdpInitialStoragePartition};
use axum::http::HeaderMap;
use moli_core::{LayoutPolicy, OptionalResourceFetchMask, runtime::NavigationRuntimeConfig};
use moli_fetch::FetchConfig;
use std::sync::Arc;

fn stylesheet_context(mask: OptionalResourceFetchMask) -> TestContext {
    let runtime_config =
        NavigationRuntimeConfig::new(FetchConfig::default(), mask, true, LayoutPolicy::Lazy);
    TestContext::from_conn(
        CdpConnection::new_with_initial_storage_partition_and_runtime_config(
            CdpInitialStoragePartition::temporary()
                .expect("temporary browser storage should initialize"),
            runtime_config,
        ),
    )
}

/// Chromium sends the declaring stylesheet's URL as the Referer of a CSS font
/// (K12b differential: Moli sent the page URL). Fonts declared in an inline
/// `<style>` keep the page as their referrer.
#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_fonts_send_the_stylesheet_url_as_referer() {
    let seen: Arc<parking_lot::Mutex<Vec<(String, Option<String>)>>> = Arc::default();
    let record = |seen: Arc<parking_lot::Mutex<Vec<(String, Option<String>)>>>,
                  path: &'static str| {
        move |headers: HeaderMap| {
            let seen = seen.clone();
            async move {
                let referer = headers
                    .get("referer")
                    .map(|value| value.to_str().unwrap().to_owned());
                seen.lock().push((path.to_owned(), referer));
                ([(CONTENT_TYPE.as_str(), "font/woff2")], "wOF2")
            }
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/page",
            get(|| async {
                (
                    [(CONTENT_TYPE.as_str(), "text/html")],
                    "<!doctype html><link rel=stylesheet href=/css/style.css>\
                     <style>@font-face{font-family:I;src:url(/inline.woff2) format('woff2')}\
                     .i{font-family:I}</style><p class=f>font probe</p><p class=i>inline</p>",
                )
            }),
        )
        .route(
            "/css/style.css",
            get(|| async {
                (
                    [(CONTENT_TYPE.as_str(), "text/css")],
                    "@font-face{font-family:F;src:url(/font.woff2) format('woff2')}.f{font-family:F}",
                )
            }),
        )
        .route("/font.woff2", get(record(seen.clone(), "/font.woff2")))
        .route("/inline.woff2", get(record(seen.clone(), "/inline.woff2")));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut ctx = stylesheet_context(OptionalResourceFetchMask::FONT);
    let page = format!("http://{addr}/page");
    with_loaded_http_document_async(&mut ctx, &page, "SID-page", "TID-page").await;
    // Layout makes both faces used; fonts.ready waits for their loads.
    let mut requests = Vec::new();
    for _ in 0..50 {
        ctx.process_and_wait_for_response_async(json!({
            "id": 99300, "sessionId": "SID-page", "method": "Runtime.evaluate",
            "params": {"expression": "document.body.offsetHeight; document.fonts.ready.then(() => 1)",
                       "awaitPromise": true, "returnByValue": true}
        }))
        .await;
        let _ = take_response_by_id(&mut ctx, 99300);
        requests = seen.lock().clone();
        if requests.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    server.abort();
    requests.sort();
    requests.dedup();
    assert_eq!(
        requests,
        [
            (
                "/font.woff2".to_owned(),
                Some(format!("http://{addr}/css/style.css"))
            ),
            ("/inline.woff2".to_owned(), Some(page)),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_images_use_the_declaring_sheet_for_referer_and_timing() {
    use axum::http::{StatusCode, Uri};
    use axum::response::Redirect;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/page", get(|| async {
            axum::response::Html(
                "<!doctype html><base href=/assets/><link rel=stylesheet href=/redirect>\
                 <style>.inline{background-image:url(inline.png)}</style>\
                 <p class=linked>linked</p><p class=imported>imported</p><p class=inline>inline</p>"
            )
        }))
        .route("/redirect", get(|| async { Redirect::temporary("/css/style.css?v=1") }))
        .route("/css/style.css", get(|| async {
            ([(CONTENT_TYPE, "text/css")],
             "@import 'nested/inner.css'; .linked{background-image:url(linked.png)}")
        }))
        .route("/css/nested/inner.css", get(|| async {
            ([(CONTENT_TYPE, "text/css")], ".imported{background-image:url(imported.png)}")
        }))
        .route("/{*path}", get(move |uri: Uri, headers: HeaderMap| {
            let tx = tx.clone();
            async move {
                let referer = headers.get("referer").map(|h| h.to_str().unwrap().to_owned());
                if uri.path().ends_with(".png") {
                    tx.send((uri.path().to_owned(), referer)).unwrap();
                }
                StatusCode::NO_CONTENT
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut ctx = stylesheet_context(OptionalResourceFetchMask::IMAGE);
    let page = format!("{origin}/page");
    with_loaded_http_document_async(&mut ctx, &page, "SID-page", "TID-page").await;

    // The navigation fixture returns at document commit. Wait for the linked
    // sheet and its imports before taking the snapshot that requests images.
    ctx.process_and_wait_for_response_async(json!({
        "id": 99300, "sessionId": "SID-page", "method": "Runtime.evaluate",
        "params": {
            "expression": "document.readyState === 'complete' || new Promise(resolve => addEventListener('load', () => resolve(true), {once:true}))",
            "awaitPromise": true, "returnByValue": true
        }
    }))
    .await;
    let loaded = take_response_by_id(&mut ctx, 99300);
    assert_eq!(loaded["result"]["result"]["value"], true, "{loaded}");

    ctx.process_and_wait_for_response_async(json!({
        "id": 99301, "sessionId": "SID-page", "method": "Page.captureScreenshot",
        "params": {"clip": {"x":0, "y":0, "width":8, "height":8, "scale":1}}
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 99301);
    assert!(response["result"]["data"].is_string(), "{response}");
    let mut requests = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while requests.len() < 3 {
            requests.push(rx.recv().await.unwrap());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing CSS image requests, received {requests:?}"));
    // The server has seen the requests, but the renderer may still be reading
    // the responses. Observe both buffered and newly completed image entries.
    ctx.process_and_wait_for_response_async(json!({
        "id": 99302, "sessionId": "SID-page", "method": "Runtime.evaluate",
        "params": {
            "expression": r#"new Promise(resolve => {
                const images = [];
                const observer = new PerformanceObserver(list => {
                    for (const entry of list.getEntries()) {
                        const path = new URL(entry.name).pathname;
                        if (path.endsWith('.png')) images.push([path, entry.initiatorUrl]);
                    }
                    if (images.length >= 3) {
                        observer.disconnect();
                        resolve(images.sort());
                    }
                });
                observer.observe({type: 'resource', buffered: true});
            })"#,
            "awaitPromise": true, "returnByValue": true
        }
    }))
    .await;
    let timings = take_response_by_id(&mut ctx, 99302);
    server.abort();
    requests.sort();
    assert_eq!(
        requests,
        [
            ("/assets/inline.png".to_owned(), Some(page)),
            (
                "/css/linked.png".to_owned(),
                Some(format!("{origin}/css/style.css?v=1"))
            ),
            (
                "/css/nested/imported.png".to_owned(),
                Some(format!("{origin}/css/nested/inner.css"))
            ),
        ]
    );
    assert_eq!(
        timings["result"]["result"]["value"],
        json!(requests),
        "{timings}"
    );
}
