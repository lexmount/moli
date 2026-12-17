use super::*;
use axum::http::{HeaderMap, StatusCode, header::CONTENT_RANGE};
use serde_json::Value;
use std::sync::Arc;

type Seen = Arc<parking_lot::Mutex<Vec<(String, Option<String>, Option<String>)>>>;

/// Chromium's first request for `<video>`/`<audio>` carries `Range: bytes=0-`
/// (and so `Accept-Encoding: identity`); K12b differential: Moli sent none.
/// A 206 answer and a range-ignoring 200 answer must both load.
#[tokio::test(flavor = "multi_thread")]
async fn media_elements_request_an_open_byte_range_and_accept_206_or_200() {
    use crate::conn::{CdpConnection, CdpInitialStoragePartition};
    use moli_core::{LayoutPolicy, OptionalResourceFetchMask, runtime::NavigationRuntimeConfig};
    use moli_fetch::FetchConfig;

    // With media decoding enabled, a header-only response fails before canplay.
    const VIDEO: &[u8] =
        include_bytes!("../../../../../multi-media/moli-video/tests/fixtures/primary-colors.mp4");
    const AUDIO: &[u8] =
        include_bytes!("../../../../../multi-media/moli-video/tests/fixtures/aac-fragmented.mp4");

    let seen: Seen = Arc::default();
    let media = |seen: Seen, path: &'static str, partial: bool| {
        move |headers: HeaderMap| {
            let seen = seen.clone();
            async move {
                let field = |name: &str| {
                    headers
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_owned())
                };
                seen.lock()
                    .push((path.to_owned(), field("range"), field("accept-encoding")));
                if partial {
                    let size = VIDEO.len();
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [(CONTENT_TYPE, "video/mp4")],
                        [(CONTENT_RANGE, format!("bytes 0-{}/{size}", size - 1))],
                        VIDEO,
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, [(CONTENT_TYPE, "audio/mp4")], AUDIO).into_response()
                }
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
                    "<!doctype html><video id=v src=/video.mp4 preload=auto muted></video>\
                     <audio id=a src=/audio.m4a preload=auto></audio>",
                )
            }),
        )
        .route("/video.mp4", get(media(seen.clone(), "/video.mp4", true)))
        .route("/audio.m4a", get(media(seen.clone(), "/audio.m4a", false)));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let runtime_config = NavigationRuntimeConfig::new(
        FetchConfig::default(),
        OptionalResourceFetchMask::AUDIO | OptionalResourceFetchMask::VIDEO,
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
    with_loaded_http_document_async(
        &mut ctx,
        &format!("http://{addr}/page"),
        "SID-page",
        "TID-page",
    )
    .await;
    // `networkState` leaves NETWORK_LOADING (2) once each response settled;
    // NETWORK_NO_SOURCE (3) would mean the answer was treated as a failure.
    let mut states = Value::Null;
    for _ in 0..50 {
        ctx.process_and_wait_for_response_async(json!({
            "id": 99400, "sessionId": "SID-page", "method": "Runtime.evaluate",
            "params": {"expression": "[v.networkState, a.networkState, !!v.error, !!a.error]",
                       "returnByValue": true}
        }))
        .await;
        states = take_response_by_id(&mut ctx, 99400)["result"]["result"]["value"].clone();
        if seen.lock().len() >= 2 && states[0] != 2 && states[1] != 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    server.abort();
    let mut requests = seen.lock().clone();
    requests.sort();
    requests.dedup();
    let range = || (Some("bytes=0-".to_owned()), Some("identity".to_owned()));
    assert_eq!(
        requests,
        [
            ("/audio.m4a".to_owned(), range().0, range().1),
            ("/video.mp4".to_owned(), range().0, range().1),
        ]
    );
    assert_eq!(
        states,
        json!([1, 1, false, false]),
        "both the 206 video and the 200 audio should reach NETWORK_IDLE without errors"
    );
}
