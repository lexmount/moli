use super::{
    Output, fixture_runtime, run_fetch_cli_with_dump_and_args, run_fetch_cli_without_dump_with_args,
};
use anyhow::Result;
use axum::{Router, response::Html, routing::get};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Value, json};

// The parser-time script records what the Document saw before load.
const PAGE: &str = "<!doctype html><style>html,body{margin:0}main{height:1000px}</style>\
<script>window.atParse=[innerWidth,innerHeight,devicePixelRatio]</script><main></main>";

const WINDOW_METRICS: &str = "[atParse, innerWidth, innerHeight, outerWidth, outerHeight, \
devicePixelRatio, matchMedia('(max-width: 800px)').matches]";

fn page_url() -> String {
    format!("data:text/html;base64,{}", BASE64_STANDARD.encode(PAGE))
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "moli fetch failed: stdout_bytes={}\nstderr={}",
        output.stdout.len(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn window_metrics(url: &str, args: &[&str]) -> Result<Value> {
    let mut cli_args = args.to_vec();
    cli_args.extend(["--eval", WINDOW_METRICS]);
    let output = run_fetch_cli_without_dump_with_args(url, &cli_args)?;
    assert_success(&output);
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn png_size(output: &Output) -> (u32, u32) {
    assert_success(output);
    assert!(output.stdout.starts_with(b"\x89PNG\r\n\x1a\n"));
    let dimension =
        |offset: usize| u32::from_be_bytes(output.stdout[offset..offset + 4].try_into().unwrap());
    (dimension(16), dimension(20))
}

#[test]
fn viewport_flags_size_the_window_before_page_scripts_run() -> Result<()> {
    let url = page_url();
    assert_eq!(
        window_metrics(
            &url,
            &["--window-size=800,600", "--force-device-scale-factor=2"]
        )?,
        json!([[800, 600, 2], 800, 600, 800, 600, 2, true])
    );
    assert_eq!(
        window_metrics(&url, &[])?,
        json!([[1920, 1080, 1], 1920, 1080, 1920, 1080, 1, false])
    );
    Ok(())
}

#[test]
fn viewport_flags_survive_a_followed_navigation() -> Result<()> {
    let runtime = fixture_runtime()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let url = format!("http://{}/", listener.local_addr()?);
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html("<script>location.replace('/next')</script>") }),
        )
        .route("/next", get(|| async { Html(PAGE) }));
    let server = runtime.spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("viewport fixture should serve");
    });
    let metrics = window_metrics(
        &url,
        &["--viewport", "800x600", "--force-device-scale-factor", "2"],
    );
    server.abort();
    assert_eq!(
        metrics?,
        json!([[800, 600, 2], 800, 600, 800, 600, 2, true])
    );
    Ok(())
}

#[test]
fn quirks_iframe_percentage_height_centers_the_inline_block_content() -> Result<()> {
    const CONTENT: &str = r#"<style>
      body { margin: 1px; overflow: hidden; }
      .row { padding: 3px; border: 2px solid transparent; }
      .box { display: inline-block; height: 100%; }
      .label { position: relative; top: 7px; height: 86px; }
    </style>
    <div class="row"><div class="box"><div class="label">Label</div></div></div>"#;
    let runtime = fixture_runtime()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let url = format!("http://{}/", listener.local_addr()?);
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                Html(
                    r#"<!doctype html><iframe width="288" height="102" src="/quirks"></iframe>
                    <iframe width="288" height="102" src="/standards"></iframe>"#,
                )
            }),
        )
        .route("/quirks", get(|| async { Html(CONTENT) }))
        .route(
            "/standards",
            get(|| async { Html(format!("<!doctype html>{CONTENT}")) }),
        );
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let output = run_fetch_cli_without_dump_with_args(
        &url,
        &[
            "--realtime",
            "--wait",
            "load",
            "--eval",
            r#"Array.from(document.querySelectorAll('iframe'), frame => {
                const doc = frame.contentDocument;
                const box = doc.querySelector('.box').getBoundingClientRect();
                const label = doc.querySelector('.label').getBoundingClientRect();
                return [doc.compatMode, box.height,
                    label.y + label.height / 2 - box.y - box.height / 2];
            })"#,
        ],
    );
    server.abort();
    let output = output?;
    assert_success(&output);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!([["BackCompat", 100, 0], ["CSS1Compat", 86, 7]])
    );
    Ok(())
}

#[test]
fn screenshots_use_the_viewport_size_in_device_pixels() -> Result<()> {
    let url = page_url();
    let args = [
        "--layout",
        "--viewport",
        "300x200",
        "--force-device-scale-factor",
        "2",
    ];
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            &url,
            "screenshot",
            &args
        )?),
        (600, 400)
    );
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            &url,
            "screenshot_full",
            &args
        )?),
        (600, 2000)
    );
    assert_eq!(
        png_size(&run_fetch_cli_with_dump_and_args(
            "about:blank",
            "screenshot",
            &args
        )?),
        (600, 400)
    );
    Ok(())
}
