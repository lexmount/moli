use super::*;
use futures_util::StreamExt;
use tokio::sync::Notify;

const PREFIX: &str = "<!doctype html><body>first";
const SUFFIX: &str = "last</body>";

#[derive(Clone, Copy, Debug)]
enum Action {
    Continue,
    ReadAndContinue,
    Replace,
    ReadAndReplace,
    Redirect,
    Fail,
    NoContent,
    Download,
    FailedDownload,
    UnsupportedViewer,
}

#[tokio::test(flavor = "multi_thread")]
async fn html_response_pauses_before_eof_for_main_frame_and_popup() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for entry in [
                NavigationEntry::Main,
                NavigationEntry::Frame,
                NavigationEntry::Popup,
            ] {
                for action in [Action::Continue, Action::Replace] {
                    check_response(entry, action).await;
                }
            }
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn iframe_html_response_body_follows_the_final_fetch_decision() {
    for action in [
        Action::ReadAndContinue,
        Action::ReadAndReplace,
        Action::Redirect,
        Action::Fail,
        Action::NoContent,
        Action::Download,
        Action::FailedDownload,
        Action::UnsupportedViewer,
    ] {
        check_response(NavigationEntry::Frame, action).await;
    }
}

async fn check_response(entry: NavigationEntry, action: Action) {
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let content_type = if matches!(action, Action::UnsupportedViewer) {
        "application/pdf"
    } else {
        "text/html"
    };
    let server = tokio::spawn(async move {
        let router = Router::new()
            .route(
                "/page",
                get(|| async { axum::response::Html("<!doctype html><iframe></iframe>") }),
            )
            .route(
                "/destination",
                get(|| async { axum::response::Html("<body>redirected</body>") }),
            )
            .route(
                "/held",
                get(move || {
                    let gate = gate.clone();
                    async move {
                        let chunks =
                            futures_util::stream::once(async { Ok::<_, std::io::Error>(PREFIX) })
                                .chain(futures_util::stream::once(async move {
                                    gate.notified().await;
                                    Ok::<_, std::io::Error>(SUFFIX)
                                }));
                        (
                            [("Content-Type", content_type)],
                            axum::body::Body::from_stream(chunks),
                        )
                    }
                }),
            );
        axum::serve(listener, router).await.unwrap();
    });
    let mut ctx = TestContext::new();
    with_loaded_http_document(&mut ctx, &format!("{origin}/page"), "SID-1", "TID-1").await;
    if matches!(entry, NavigationEntry::Main) {
        ctx.enable_background_navigation_scheduler_for_test();
    }
    let url = format!("{origin}/held");
    let session = begin_intercepted_navigation(
        &mut ctx,
        entry,
        &url,
        json!({"urlPattern":"*/held","resourceType":"Document","requestStage":"Response"}),
    )
    .await;
    let paused = ctx
        .wait_for_scheduler_message("paused HTML response before EOF", |event| {
            event["method"] == "Fetch.requestPaused"
                && event["sessionId"] == session
                && event["params"]["request"]["url"] == url
        })
        .await;
    assert_eq!(
        paused["params"]["responseStatusCode"], 200,
        "{entry:?} {action:?}: {paused}"
    );
    let request_id = &paused["params"]["requestId"];
    let network_id = paused["params"]["networkId"].as_str().unwrap();
    let original = format!("{PREFIX}{SUFFIX}");
    let download = if matches!(action, Action::Download) {
        Some(ctx.allow_downloads(41_007).await)
    } else {
        None
    };

    if matches!(action, Action::ReadAndContinue) {
        release.notify_one();
        let read = command(
            &mut ctx,
            41_008,
            "Fetch.getResponseBody",
            json!({"requestId":request_id}),
        )
        .await;
        assert_eq!(read["result"]["body"], STANDARD.encode(original.as_bytes()));
    } else if matches!(action, Action::ReadAndReplace) {
        let stream = command(
            &mut ctx,
            41_008,
            "Fetch.takeResponseBodyAsStream",
            json!({"requestId":request_id}),
        )
        .await;
        let read = command(
            &mut ctx,
            41_009,
            "IO.read",
            json!({
                "handle":stream["result"]["stream"], "size":PREFIX.len()
            }),
        )
        .await;
        assert_eq!(read["result"]["data"], PREFIX);
        assert_eq!(read["result"]["eof"], false);
    }
    let (method, params) = match action {
        Action::Continue | Action::ReadAndContinue | Action::UnsupportedViewer => {
            ("Fetch.continueResponse", json!({"requestId": request_id}))
        }
        Action::Replace | Action::ReadAndReplace => (
            "Fetch.fulfillRequest",
            json!({
                "requestId":request_id, "responseCode":200,
                "responseHeaders":[{"name":"Content-Type","value":"text/html"}],
                "body":STANDARD.encode("<body>replacement</body>")
            }),
        ),
        Action::Redirect => (
            "Fetch.continueResponse",
            json!({
                "requestId":request_id, "responseCode":302, "responsePhrase":"Found",
                "responseHeaders":[{"name":"Location","value":"/destination"}]
            }),
        ),
        Action::Fail => (
            "Fetch.failRequest",
            json!({"requestId":request_id, "errorReason":"BlockedByClient"}),
        ),
        Action::NoContent => (
            "Fetch.continueResponse",
            json!({
                "requestId":request_id, "responseCode":205, "responsePhrase":"Reset Content",
                "responseHeaders":[{"name":"Content-Type","value":"text/html"}]
            }),
        ),
        Action::Download | Action::FailedDownload => (
            "Fetch.continueResponse",
            json!({
                "requestId":request_id,
                "responseCode": if matches!(action, Action::Download) {200} else {404},
                "responsePhrase": if matches!(action, Action::Download) {"OK"} else {"Not Found"},
                "responseHeaders":[{"name":"Content-Disposition","value":"attachment; filename=held.html"}]
            }),
        ),
    };
    session_command(&mut ctx, &session, 41_010, method, params).await;
    if matches!(action, Action::Continue | Action::UnsupportedViewer) {
        if matches!(entry, NavigationEntry::Frame) {
            // The renderer must still answer commands while the iframe awaits its body.
            let eval = command(
                &mut ctx,
                41_011,
                "Runtime.evaluate",
                json!({"expression":"location.pathname"}),
            )
            .await;
            assert_eq!(eval["result"]["result"]["value"], "/page");
        }
        release.notify_one();
    }

    let terminal = ctx
        .wait_for_scheduler_message("held navigation terminal", |event| {
            matches!(
                event["method"].as_str(),
                Some("Network.loadingFinished" | "Network.loadingFailed")
            ) && event["sessionId"] == session
                && event["params"]["requestId"] == network_id
        })
        .await;
    if matches!(
        action,
        Action::NoContent | Action::Fail | Action::Download | Action::FailedDownload
    ) {
        assert_eq!(
            terminal["method"], "Network.loadingFailed",
            "{action:?}: {terminal}"
        );
        let expected = match action {
            Action::Fail => "net::ERR_BLOCKED_BY_CLIENT",
            Action::FailedDownload => "net::ERR_INVALID_RESPONSE",
            _ => "net::ERR_ABORTED",
        };
        assert_eq!(terminal["params"]["errorText"], expected, "{action:?}");
        if let Some(root) = download {
            release.notify_one();
            ctx.assert_download(&root, "held.html", Some(original.as_bytes()))
                .await;
        }
    } else {
        assert_eq!(
            terminal["method"], "Network.loadingFinished",
            "{entry:?} {action:?}: {terminal}"
        );
        if matches!(action, Action::ReadAndContinue | Action::UnsupportedViewer) {
            assert_eq!(terminal["params"]["encodedDataLength"], original.len());
            let captured = command(
                &mut ctx,
                41_012,
                "Network.getResponseBody",
                json!({"requestId": network_id}),
            )
            .await;
            assert_eq!(
                captured["result"],
                json!({"body":original,"base64Encoded":false})
            );
        }
        let expected = match action {
            Action::Redirect => "redirected",
            Action::Replace | Action::ReadAndReplace => "replacement",
            Action::UnsupportedViewer => "about:blank",
            _ => "firstlast",
        };
        let expression = match entry {
            NavigationEntry::Frame if matches!(action, Action::UnsupportedViewer) => {
                "document.querySelector('iframe').contentWindow.location.href"
            }
            NavigationEntry::Frame => {
                "document.querySelector('iframe').contentDocument.body.textContent"
            }
            _ => "document.body.textContent",
        };
        evaluate_until_value_async(
            &mut ctx,
            &session,
            41_020,
            expression,
            &json!(expected),
            "the committed document uses the selected response",
        )
        .await;
    }
    release.notify_one();
    server.abort();
}
