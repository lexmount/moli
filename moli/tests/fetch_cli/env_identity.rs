use super::{Output, fixture_runtime, run_fetch_cli_without_dump_with_args};
use anyhow::Result;
use axum::{Json, Router, extract::State, http::HeaderMap, response::Html, routing::get};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tokio::{net::TcpListener, task::JoinHandle};

/// Everything a page can observe about its environment, plus the request
/// headers the server saw for the navigation and for a fetch() subresource.
pub(super) const ENVIRONMENT_PROBE: &str = r#"(async () => {
    const fixed = new Date('2024-01-15T12:00:00Z');
    const options = Intl.DateTimeFormat().resolvedOptions();
    const geolocation = await new Promise(resolve => navigator.geolocation.getCurrentPosition(
        p => resolve({ latitude: p.coords.latitude, longitude: p.coords.longitude, accuracy: p.coords.accuracy }),
        e => resolve({ error: e.code }),
        { timeout: 1000 }));
    const uaData = navigator.userAgentData;
    const highEntropy = uaData ? await uaData.getHighEntropyValues(
        ['platformVersion', 'architecture', 'bitness', 'model', 'fullVersionList']) : null;
    return {
        timeZone: options.timeZone,
        intlLocale: options.locale,
        timezoneOffset: fixed.getTimezoneOffset(),
        dateString: fixed.toString(),
        language: navigator.language,
        languages: navigator.languages,
        geolocation,
        geolocationPermission: (await navigator.permissions.query({ name: 'geolocation' })).state,
        userAgent: navigator.userAgent,
        appVersion: navigator.appVersion,
        platform: navigator.platform,
        vendor: navigator.vendor,
        uaData: uaData ? uaData.toJSON() : null,
        highEntropy,
        navigationHeaders: await (await fetch('/navigation-headers')).json(),
        fetchHeaders: await (await fetch('/echo')).json(),
    };
})()"#;

fn header_object(headers: &HeaderMap) -> Value {
    let mut object = Map::new();
    for (name, value) in headers {
        object.insert(
            name.as_str().to_owned(),
            Value::String(String::from_utf8_lossy(value.as_bytes()).into_owned()),
        );
    }
    Value::Object(object)
}

/// `/` records its own request headers; `/echo` returns the caller's.
pub(super) async fn spawn_header_echo_server() -> Result<(String, JoinHandle<()>)> {
    let navigation = Arc::new(Mutex::new(Value::Null));
    let app = Router::new()
        .route(
            "/",
            get(
                |State(navigation): State<Arc<Mutex<Value>>>, headers: HeaderMap| async move {
                    *navigation.lock() = header_object(&headers);
                    Html("<!doctype html><title>environment</title>")
                },
            ),
        )
        .route(
            "/navigation-headers",
            get(|State(navigation): State<Arc<Mutex<Value>>>| async move {
                Json(navigation.lock().clone())
            }),
        )
        .route(
            "/echo",
            get(|headers: HeaderMap| async move { Json(header_object(&headers)) }),
        )
        .with_state(navigation);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Ok((base, task))
}

pub(super) fn probe_environment(args: &[&str]) -> Result<Value> {
    let runtime = fixture_runtime()?;
    let (base, task) = runtime.block_on(spawn_header_echo_server())?;
    let mut cli_args = args.to_vec();
    cli_args.extend(["--wait-until", "load", "--eval", ENVIRONMENT_PROBE]);
    let output = run_fetch_cli_without_dump_with_args(&format!("{base}/"), &cli_args);
    task.abort();
    let output = output?;
    assert_success(&output);
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "moli fetch failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn launch_timezone_locale_and_geolocation_reach_page_apis_and_request_headers() -> Result<()> {
    // St. John's -03:30 cannot coincide with a CI host's zone by accident.
    let probe = probe_environment(&[
        "--timezone",
        "America/St_Johns",
        "--locale",
        "de-CH",
        "--geolocation",
        "22.3,114.2,30",
    ])?;
    assert_eq!(probe["timeZone"], "America/St_Johns");
    assert_eq!(probe["timezoneOffset"], 210);
    assert!(
        probe["dateString"].as_str().unwrap().contains("GMT-0330"),
        "{probe}"
    );
    assert_eq!(probe["intlLocale"], "de-CH");
    assert_eq!(probe["language"], "de-CH");
    assert_eq!(probe["languages"], json!(["de-CH", "de"]));
    assert_eq!(
        probe["navigationHeaders"]["accept-language"],
        "de-CH,de;q=0.9"
    );
    assert_eq!(probe["fetchHeaders"]["accept-language"], "de-CH,de;q=0.9");
    assert_eq!(
        probe["geolocation"],
        json!({"latitude": 22.3, "longitude": 114.2, "accuracy": 30})
    );
    // Same permission state Moli reports for a CDP geolocation override.
    assert_eq!(probe["geolocationPermission"], "prompt");
    Ok(())
}

#[test]
fn accept_lang_outranks_locale_for_navigator_and_headers_only() -> Result<()> {
    let probe = probe_environment(&["--locale", "de-CH", "--accept-language", "fr-FR,en"])?;
    assert_eq!(probe["intlLocale"], "de-CH");
    assert_eq!(probe["languages"], json!(["fr-FR", "en"]));
    assert_eq!(
        probe["navigationHeaders"]["accept-language"],
        "fr-FR,fr;q=0.9,en;q=0.8"
    );
    // No launch geolocation: no position source, as before this option existed.
    assert_eq!(probe["geolocation"], json!({"error": 2}));
    Ok(())
}

#[test]
fn unknown_launch_timezone_refuses_to_start() -> Result<()> {
    let output = run_fetch_cli_without_dump_with_args(
        "about:blank",
        &["--timezone", "Mars/Olympus", "--eval", "1"],
    )?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("invalid_timezone") && stderr.contains("Mars/Olympus"),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
    Ok(())
}
