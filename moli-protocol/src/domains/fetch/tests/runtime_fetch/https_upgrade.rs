use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

use crate::testing::{
    TestContext, real_layout_test_connection, wait_until_frame_stopped_loading, wait_until_message,
};

use super::{
    fulfilled_redirects::command, wait_for_request_paused_on_session, with_loaded_http_document,
};

const HOST: &str = "https-upgrade.example.org";
const HTTP: &str = "http://https-upgrade.example.org";
const HTTPS: &str = "https://https-upgrade.example.org";
const TARGET: &str = "https://https-upgrade.example.org/controlled/home";
const HTTP_TARGET: &str = "http://https-upgrade.example.org/controlled/home";
const WORKER: &str = r#"
self.addEventListener('install', event => event.waitUntil(self.skipWaiting()));
self.addEventListener('activate', event => event.waitUntil(clients.claim()));
self.addEventListener('fetch', event => {
    if (event.request.mode === 'navigate' && new URL(event.request.url).pathname === '/controlled/home') {
        event.respondWith(new Response('<!doctype html><title>service worker</title>', {
            headers: { 'Content-Type': 'text/html' },
        }));
    }
});
"#;

struct UpgradeProxy {
    certificate: String,
    url: String,
    requests: Arc<Mutex<Vec<(String, bool)>>>,
    task: JoinHandle<()>,
}

impl UpgradeProxy {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let cert = rcgen::generate_simple_self_signed(vec![
            HOST.to_owned(),
            "192.0.2.1".to_owned(),
            "2001:db8::1".to_owned(),
        ])
        .unwrap();
        let key = PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der());
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key.into())
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let observed = observed.clone();
                tokio::spawn(async move {
                    let Ok(line) = read_request_line(&mut stream).await else {
                        return;
                    };
                    if line.starts_with("CONNECT ") {
                        if stream
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await
                            .is_ok()
                            && let Ok(mut tls) = acceptor.accept(stream).await
                            && let Ok(line) = read_request_line(&mut tls).await
                        {
                            let _ = serve_request(&mut tls, &line, true, &observed).await;
                        }
                    } else {
                        let _ = serve_request(&mut stream, &line, false, &observed).await;
                    }
                });
            }
        });
        Self {
            certificate: STANDARD.encode(cert.cert.der()),
            url,
            requests,
            task,
        }
    }

    fn secure_attempts(&self, path: &str) -> Vec<bool> {
        self.requests
            .lock()
            .iter()
            .filter_map(|(target, secure)| (target == path).then_some(*secure))
            .collect()
    }

    async fn context(&self) -> TestContext {
        let mut connection = real_layout_test_connection();
        connection
            .set_http_proxy_override_async(Some(self.url.clone()))
            .await;
        connection.set_tls_verify_host_async(false).await;
        let mut ctx = TestContext::from_conn(connection);
        with_loaded_http_document(
            &mut ctx,
            &format!("{HTTPS}/controlled/start"),
            "SID-1",
            "TID-1",
        )
        .await;
        ctx.sent.clear();
        ctx
    }
}

impl Drop for UpgradeProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_request_line(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<String> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await?;
    let mut header = String::new();
    while reader.read_line(&mut header).await? > 0 && header != "\r\n" {
        header.clear();
    }
    Ok(request_line)
}

async fn serve_request(
    stream: &mut (impl AsyncWrite + Unpin),
    request: &str,
    secure: bool,
    observed: &Mutex<Vec<(String, bool)>>,
) -> std::io::Result<()> {
    let Some(target) = request.split_whitespace().nth(1) else {
        return Ok(());
    };
    let path = target.strip_prefix(HTTP).unwrap_or(target);
    observed.lock().push((path.to_owned(), secure));
    let location = match (secure, path) {
        (true, "/login-controlled") => Some("/controlled/home"),
        (true, "/login-legacy") => Some("/legacy"),
        (true, "/login-repeat" | "/repeat") => Some("/repeat"),
        _ => None,
    };
    let response = if let Some(location) = location {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {HTTP}{location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    } else if path == "/no-content" {
        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_owned()
    } else if path == "/attachment" {
        "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=file.txt\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_owned()
    } else {
        let (mime, body) = match (secure, path) {
            (true, "/legacy") | (false, "/repeat" | "/download") => return stream.shutdown().await,
            (true, "/certificate") => (
                "text/html",
                r#"<!doctype html><script src="/certificate.js"></script>"#,
            ),
            (true, "/certificate.js") => ("text/javascript", "void 0;"),
            (true, "/controlled/sw.js") => ("text/javascript", WORKER),
            (false, "/legacy") => ("text/html", "<!doctype html><title>HTTP fallback</title>"),
            _ => ("text/html", "<!doctype html><title>origin response</title>"),
        };
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

#[tokio::test(flavor = "multi_thread")]
async fn network_certificate_comes_from_the_observed_document_connection() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    command(&mut ctx, 1, "Network.enable", json!({})).await;
    let url = format!("{HTTPS}/certificate");
    navigate(&mut ctx, 2, &url).await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    let response = ctx
        .sent
        .iter()
        .find(|event| {
            event["method"] == "Network.responseReceived"
                && event["params"]["response"]["url"] == url
        })
        .expect("document response");
    let tls = &response["params"]["response"]["securityDetails"];
    assert!(tls["protocol"].as_str().unwrap().starts_with("TLS"));
    assert_eq!(tls["sanList"], json!([HOST, "192.0.2.1", "2001:db8::1"]));
    assert!(tls["validFrom"].as_i64().unwrap() < tls["validTo"].as_i64().unwrap());
    let script = ctx
        .sent
        .iter()
        .find(|event| {
            event["method"] == "Network.responseReceived"
                && event["params"]["response"]["url"] == format!("{HTTPS}/certificate.js")
        })
        .expect("script response");
    let script = &script["params"]["response"];
    assert_eq!(script["securityDetails"]["sanList"], tls["sanList"]);
    assert_eq!(script["securityDetails"]["issuer"], tls["issuer"]);
    assert_eq!(script["remoteIPAddress"], "127.0.0.1");
    assert_eq!(
        script["remotePort"],
        url::Url::parse(&proxy.url).unwrap().port().unwrap()
    );
    assert_eq!(proxy.secure_attempts("/certificate.js"), [true]);
    for (id, origin, expected) in [
        (3, HTTPS, json!([proxy.certificate])),
        (4, HTTP, json!([])),
        (5, "https://https-upgrade.example.org:8443", json!([])),
    ] {
        let result = command(
            &mut ctx,
            id,
            "Network.getCertificate",
            json!({"origin":origin}),
        )
        .await;
        assert_eq!(result["result"]["tableNames"], expected);
    }
    command(&mut ctx, 6, "Network.disable", json!({})).await;
    let cleared = command(
        &mut ctx,
        7,
        "Network.getCertificate",
        json!({"origin": HTTPS}),
    )
    .await;
    assert_eq!(cleared["result"]["tableNames"], json!([]));
    navigate(&mut ctx, 8, &format!("{HTTPS}/unobserved")).await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    command(&mut ctx, 9, "Network.enable", json!({})).await;
    let unobserved = command(
        &mut ctx,
        10,
        "Network.getCertificate",
        json!({"origin": HTTPS}),
    )
    .await;
    assert_eq!(unobserved["result"]["tableNames"], json!([]));
    assert_eq!(proxy.secure_attempts("/certificate"), [true]);
}

#[tokio::test]
async fn superseded_no_content_and_download_cannot_replace_the_document_certificate() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let proxy = UpgradeProxy::start().await;
            for path in ["/no-content", "/attachment"] {
                let mut ctx = proxy.context().await;
                command(&mut ctx, 1, "Network.enable", json!({})).await;

                // Hold the old response at the background owner boundary until
                // another origin has committed its document on the same target.
                let (sender, mut completions) = tokio::sync::mpsc::unbounded_channel();
                ctx.with_fixture(|conn| {
                    conn.set_background_navigation_completion_sender(sender.clone())
                });
                navigate(&mut ctx, 2, &format!("https://retired.example.org{path}")).await;
                let old =
                    tokio::time::timeout(std::time::Duration::from_secs(10), completions.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(old.kind(), "lifecycle");
                assert_eq!(proxy.secure_attempts(path), [true]);

                ctx.enable_background_navigation_scheduler_for_test();
                navigate(&mut ctx, 3, &format!("{HTTPS}/successor")).await;
                wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
                let current = command(
                    &mut ctx,
                    4,
                    "Network.getCertificate",
                    json!({"origin": HTTPS}),
                )
                .await;
                assert_eq!(current["result"]["tableNames"], json!([proxy.certificate]));

                let turn = ctx.with_fixture(|conn| {
                    conn.set_background_navigation_completion_sender(sender);
                    conn.admit_background_navigation_completion(old)
                });
                let messages = ctx
                    .route_fixture_background_turns(&mut completions, turn)
                    .await;
                assert_eq!(
                    messages.iter().filter(|message| message["id"] == 2).count(),
                    1,
                    "{messages:?}"
                );
                let after = command(
                    &mut ctx,
                    5,
                    "Network.getCertificate",
                    json!({"origin": HTTPS}),
                )
                .await;
                assert_eq!(
                    after["result"]["tableNames"],
                    json!([proxy.certificate]),
                    "{path}"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn refetched_download_uses_navigation_https_recovery() -> anyhow::Result<()> {
    let proxy = UpgradeProxy::start().await;
    let mut config = moli_fetch::FetchConfig::default();
    config.set_http_proxy(Some(proxy.url.clone()));
    config.set_tls_verify_host(false);
    let client = moli_core::network::ResourceRequestClient::new(&config)?;
    let request = moli_core::download::download_request(&format!("{HTTP}/download"), None)?;
    let response = moli_core::network::NavigationInterception::fetch_download(
        &client,
        request,
        moli_fetch::FetchCancelHandle::new(),
    )
    .await?
    .into_materialized_raw_response()
    .await?;
    assert_eq!(response.final_url.as_str(), format!("{HTTPS}/download"));
    assert_eq!(response.status, 200);
    assert_eq!(proxy.secure_attempts("/download"), [false, true]);
    Ok(())
}

async fn navigate(ctx: &mut TestContext, id: u64, url: &str) {
    ctx.process_async(json!({
        "id": id, "sessionId": "SID-1", "method": "Page.navigate", "params": {"url": url},
    }))
    .await;
}

async fn document_location_and_title(ctx: &mut TestContext, id: u64) -> Value {
    command(
        ctx,
        id,
        "Runtime.evaluate",
        json!({"expression": "[location.href, document.title]", "returnByValue": true}),
    )
    .await["result"]["result"]["value"]
        .clone()
}

fn request_header<'a>(message: &'a Value, name: &str) -> Option<&'a str> {
    message["params"]["request"]["headers"]
        .as_object()?
        .iter()
        .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value))?
        .as_str()
}

#[tokio::test(flavor = "multi_thread")]
async fn https_upgrade_admits_https_only_fetch_pattern_before_transport() {
    tokio::task::LocalSet::new()
        .run_until(assert_https_only_fetch_pattern_before_transport())
        .await;
}

async fn assert_https_only_fetch_pattern_before_transport() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    ctx.enable_background_navigation_scheduler_for_test();
    command(
        &mut ctx,
        1,
        "Fetch.enable",
        json!({"patterns": [{"urlPattern": TARGET, "resourceType": "Document"}]}),
    )
    .await;
    navigate(&mut ctx, 2, &format!("{HTTPS}/login-controlled")).await;
    let paused = wait_for_request_paused_on_session(
        &mut ctx,
        "SID-1",
        TARGET,
        Some("Document"),
        "upgraded request-stage pause",
    )
    .await;
    assert!(paused["params"]["responseStatusCode"].is_null());
    assert!(proxy.secure_attempts("/controlled/home").is_empty());
    let redirects = ctx
        .sent
        .iter()
        .filter(|event| {
            event["method"] == "Network.requestWillBeSent"
                && event["params"]["requestId"] == paused["params"]["networkId"]
        })
        .map(|event| &event["params"])
        .collect::<Vec<_>>();
    assert_eq!(
        redirects.len(),
        3,
        "one request event per hop: {redirects:?}"
    );
    assert_eq!(redirects[1]["request"]["url"], HTTP_TARGET);
    assert_eq!(redirects[2]["request"]["url"], TARGET);
    assert_eq!(redirects[2]["redirectResponse"]["status"], 307);
    assert_eq!(redirects[2]["redirectResponse"]["url"], HTTP_TARGET);

    command(
        &mut ctx,
        3,
        "Fetch.fulfillRequest",
        json!({
            "requestId": paused["params"]["requestId"],
            "responseCode": 200,
            "responseHeaders": [{"name": "Content-Type", "value": "text/html"}],
            "body": STANDARD.encode("<!doctype html><title>fulfilled upgrade</title>"),
        }),
    )
    .await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    assert_eq!(
        document_location_and_title(&mut ctx, 4).await,
        json!([TARGET, "fulfilled upgrade"])
    );
    assert!(proxy.secure_attempts("/controlled/home").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn https_upgrade_restores_headers_after_http_request_override() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    command(
        &mut ctx,
        2,
        "Fetch.enable",
        json!({"patterns": [
            {"urlPattern": HTTP_TARGET, "resourceType": "Document"},
            {"urlPattern": TARGET, "resourceType": "Document"},
        ]}),
    )
    .await;
    navigate(&mut ctx, 3, &format!("{HTTPS}/login-controlled")).await;
    let http = wait_for_request_paused_on_session(
        &mut ctx,
        "SID-1",
        HTTP_TARGET,
        Some("Document"),
        "HTTP request-stage pause",
    )
    .await;
    let user_agent = request_header(&http, "User-Agent").expect("original User-Agent");
    command(
        &mut ctx,
        4,
        "Fetch.continueRequest",
        json!({"requestId": http["params"]["requestId"], "headers": [
            {"name": "User-Agent", "value": "override"},
            {"name": "X-Hop", "value": "override"}
        ]}),
    )
    .await;
    let https = wait_for_request_paused_on_session(
        &mut ctx,
        "SID-1",
        TARGET,
        Some("Document"),
        "HTTPS request-stage pause",
    )
    .await;
    assert_eq!(request_header(&https, "User-Agent"), Some(user_agent));
    assert!(request_header(&https, "X-Hop").is_none());
    assert_eq!(
        https["params"]["redirectedRequestId"],
        http["params"]["requestId"]
    );
    assert!(proxy.secure_attempts("/controlled/home").is_empty());
    command(
        &mut ctx,
        5,
        "Fetch.continueRequest",
        json!({"requestId": https["params"]["requestId"]}),
    )
    .await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    assert_eq!(proxy.secure_attempts("/controlled/home"), [true]);
}

#[tokio::test(flavor = "multi_thread")]
async fn https_upgrade_reselects_the_service_worker_for_the_document() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    let registered = command(
        &mut ctx, 1, "Runtime.evaluate",
        json!({
            "expression": "(async () => { await navigator.serviceWorker.register('/controlled/sw.js'); await navigator.serviceWorker.ready; return true; })()",
            "awaitPromise": true, "returnByValue": true,
        }),
    )
    .await;
    assert_eq!(
        registered["result"]["result"]["value"], true,
        "{registered}"
    );

    navigate(&mut ctx, 2, &format!("{HTTPS}/login-controlled")).await;
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    assert_eq!(
        document_location_and_title(&mut ctx, 3).await,
        json!([TARGET, "service worker"])
    );
    assert!(proxy.secure_attempts("/controlled/home").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn https_upgrade_recovers_from_a_pre_response_transport_failure() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    let http = format!("{HTTP}/legacy");
    command(
        &mut ctx,
        1,
        "Fetch.enable",
        json!({"patterns": [{"urlPattern": http, "resourceType": "Document"}]}),
    )
    .await;
    navigate(&mut ctx, 2, &format!("{HTTPS}/login-legacy")).await;
    for (id, description) in [(3, "original HTTP pause"), (4, "HTTP fallback pause")] {
        let paused = wait_for_request_paused_on_session(
            &mut ctx,
            "SID-1",
            &http,
            Some("Document"),
            description,
        )
        .await;
        assert_eq!(
            proxy.secure_attempts("/legacy"),
            if id == 3 { vec![] } else { vec![true] }
        );
        command(
            &mut ctx,
            id,
            "Fetch.continueRequest",
            json!({"requestId": paused["params"]["requestId"]}),
        )
        .await;
    }
    wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
    assert_eq!(
        document_location_and_title(&mut ctx, 5).await,
        json!([http, "HTTP fallback"])
    );
    assert_eq!(proxy.secure_attempts("/legacy"), [true, false]);
}

#[tokio::test(flavor = "multi_thread")]
async fn https_upgrade_is_not_repeated_by_the_empty_http_response_retry() {
    let proxy = UpgradeProxy::start().await;
    let mut ctx = proxy.context().await;
    navigate(&mut ctx, 1, &format!("{HTTPS}/login-repeat")).await;
    wait_until_message(
        &mut ctx,
        "SID-1",
        "empty HTTP navigation failure",
        |event| event["method"] == "Network.loadingFailed" && event["params"]["type"] == "Document",
    )
    .await;
    assert_eq!(proxy.secure_attempts("/repeat"), [true, false]);
}
