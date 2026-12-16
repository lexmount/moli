use super::*;
use axum::http::HeaderMap;
use std::sync::Arc;

/// Chromium sends the declaring stylesheet's URL as the Referer of a CSS font
/// (K12b differential: Moli sent the page URL). Fonts declared in an inline
/// `<style>` keep the page as their referrer.
#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_fonts_send_the_stylesheet_url_as_referer() {
    use crate::conn::{CdpConnection, CdpInitialStoragePartition};
    use moli_core::{LayoutPolicy, OptionalResourceFetchMask, runtime::NavigationRuntimeConfig};
    use moli_fetch::FetchConfig;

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
    let runtime_config = NavigationRuntimeConfig::new(
        FetchConfig::default(),
        OptionalResourceFetchMask::FONT,
        true,
        LayoutPolicy::Lazy,
    );
    let mut ctx = TestContext::from_conn(
        CdpConnection::new_with_initial_storage_partition_and_runtime_config(
            CdpInitialStoragePartition::temporary()
                .expect("temporary browser storage should initialize"),
            runtime_config,
        ),
    );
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
