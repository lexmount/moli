use std::{convert::Infallible, process::Command, time::Duration};

use anyhow::Result;
use axum::{
    Router,
    body::{Body, Bytes},
    response::{Html, Response},
    routing::get,
};
use futures_util::{StreamExt as _, stream};

use super::{clean_output, subprocess::run_command_with_process_timeout, timing::TimingFixture};

#[tokio::test]
async fn classic_script_streaming_preserves_decoding_and_integrity() -> Result<()> {
    let app = Router::new()
        .route(
            "/page",
            get(|| async {
                Html(
                    r#"<!doctype html><meta charset="utf-8"><body>
                    <p id="bundle">pending</p><p id="legacy">pending</p>
                    <p id="integrity">blocked</p>
                    <script src="/gate.js"></script>
                    <script src="/bundle.js"></script>
                    <script src="/legacy.js"></script>
                    <script src="/rejected.js"
                        integrity="sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="></script>"#,
                )
            }),
        )
        .route(
            "/gate.js",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                ([("content-type", "text/javascript")], "window.gate = true;")
            }),
        )
        .route(
            "/bundle.js",
            get(|| async {
                let mut prefix = format!(
                    "/*{}*/ document.querySelector('#bundle').textContent = '",
                    "a".repeat(32768)
                )
                .into_bytes();
                prefix.extend_from_slice(&"🌏".as_bytes()[..1]);
                let mut suffix = "🌏".as_bytes()[1..].to_vec();
                suffix.extend_from_slice(b"' + (window.gate ? ' ready' : ' early');");
                let first = stream::once(async { Ok::<_, Infallible>(Bytes::from(prefix)) });
                let second = stream::once(async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok::<_, Infallible>(Bytes::from(suffix))
                });
                Response::builder()
                    .header("content-type", "text/javascript; charset=utf-8")
                    .body(Body::from_stream(first.chain(second)))
                    .unwrap()
            }),
        )
        .route(
            "/legacy.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=windows-1252")],
                    b"document.querySelector('#legacy').textContent = 'caf\xe9';".as_slice(),
                )
            }),
        )
        .route(
            "/rejected.js",
            get(|| async {
                (
                    [("content-type", "text/javascript")],
                    "document.querySelector('#integrity').textContent = 'ran';",
                )
            }),
        );
    let fixture = TimingFixture::serve(app).await?;
    let url = fixture.url();
    let output = tokio::task::spawn_blocking(move || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_moli"));
        command.env("MOLI_CDP_NAV_TIMING", "1").args([
            "fetch",
            "--log-level",
            "info",
            "--http-no-proxy",
            "*",
            "--wait-until",
            "load",
            "--timeout",
            "10000",
            "--dump",
            "html",
            &url,
        ]);
        run_command_with_process_timeout(command, Duration::from_secs(15))
    })
    .await??;
    let stderr = clean_output(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let html = clean_output(&output.stdout);
    assert!(html.contains(r#"<p id="bundle">🌏 ready</p>"#), "{html}");
    assert!(html.contains(r#"<p id="legacy">café</p>"#), "{html}");
    assert!(html.contains(r#"<p id="integrity">blocked</p>"#), "{html}");
    let streamed = |path: &str| {
        stderr.lines().any(|line| {
            line.contains("renderer_streamed_classic_script_compile") && line.contains(path)
        })
    };
    assert!(streamed("/bundle.js"), "{stderr}");
    assert!(!streamed("/legacy.js"), "{stderr}");
    assert!(!streamed("/rejected.js"), "{stderr}");
    Ok(())
}
