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
fn user_agent_flag_drives_platform_client_hints_and_their_headers_together() -> Result<()> {
    // (UA, navigator.platform, Sec-CH-UA-Platform, Sec-CH-UA-Mobile, platformVersion)
    for (user_agent, platform, ch_platform, ch_mobile, platform_version) in [
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
            "Win32",
            "Windows",
            "?0",
            "19.0.0",
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
            "MacIntel",
            "macOS",
            "?0",
            "15.5.0",
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
            "Linux x86_64",
            "Linux",
            "?0",
            "6.8.0",
        ),
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Mobile Safari/537.36",
            "Linux armv81",
            "Android",
            "?1",
            "10.0.0",
        ),
    ] {
        let probe = probe_environment(&["--user-agent", user_agent])?;
        assert_eq!(probe["userAgent"], user_agent);
        assert_eq!(probe["platform"], platform, "{user_agent}");
        assert_eq!(probe["vendor"], "Google Inc.");
        assert_eq!(probe["uaData"]["platform"], ch_platform, "{user_agent}");
        assert_eq!(probe["uaData"]["mobile"], ch_mobile == "?1");
        assert_eq!(probe["highEntropy"]["platformVersion"], platform_version);
        assert_eq!(
            probe["highEntropy"]["fullVersionList"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|brand| brand["version"] == "156.0.0.0")
                .count(),
            2,
            "{probe}"
        );
        let quoted = format!("\"{ch_platform}\"");
        for headers in [&probe["navigationHeaders"], &probe["fetchHeaders"]] {
            assert_eq!(headers["user-agent"], user_agent);
            assert_eq!(
                headers["sec-ch-ua-platform"],
                quoted.as_str(),
                "{user_agent}"
            );
            assert_eq!(headers["sec-ch-ua-mobile"], ch_mobile, "{user_agent}");
            assert!(
                headers["sec-ch-ua"]
                    .as_str()
                    .unwrap()
                    .contains("\"Google Chrome\";v=\"156\""),
                "{headers}"
            );
        }
    }
    Ok(())
}

#[test]
fn non_chromium_user_agent_sends_no_client_hints_but_a_matching_platform() -> Result<()> {
    let firefox = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";
    let probe = probe_environment(&["--user-agent", firefox])?;
    assert_eq!(probe["platform"], "Linux x86_64");
    assert_eq!(probe["vendor"], "");
    for headers in [&probe["navigationHeaders"], &probe["fetchHeaders"]] {
        assert!(headers.get("sec-ch-ua").is_none(), "{headers}");
        assert!(headers.get("sec-ch-ua-platform").is_none(), "{headers}");
    }
    // Kept from Chrome-with-a-UA-override: the object exists with no brands.
    assert_eq!(probe["uaData"]["brands"], json!([]));
    Ok(())
}
