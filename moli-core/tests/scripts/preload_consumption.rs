use super::*;
use anyhow::Context;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
    task::{JoinHandle, JoinSet},
};

const SCRIPT: &str = "globalThis.preloadExecuted=(globalThis.preloadExecuted||0)+1;";
const PROBE: &str = include_str!("../fixtures/preload-consumption.js");

#[derive(Default)]
struct Asset {
    count: AtomicUsize,
    started: Notify,
    released: AtomicBool,
    release: Notify,
}

impl Asset {
    async fn wait(&self, release: bool) {
        loop {
            let notified = if release {
                self.release.notified()
            } else {
                self.started.notified()
            };
            tokio::pin!(notified);
            notified.as_mut().enable();
            if if release {
                self.released.load(Ordering::Acquire)
            } else {
                self.count.load(Ordering::Acquire) != 0
            } {
                return;
            }
            notified.await;
        }
    }
}

pub(super) struct PreloadServer {
    pub(super) origin: String,
    task: JoinHandle<()>,
    assets: Arc<Mutex<HashMap<String, Arc<Asset>>>>,
}

fn css_timing_styles(token: &str) -> String {
    format!(
        "@font-face {{ font-family: Timing-{token}; src: url('/probe-asset?token={token}-font&as=font&auto=1'); }} \
         body {{ font-family: Timing-{token}; }}"
    )
}

impl Drop for PreloadServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl PreloadServer {
    pub(super) async fn spawn() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let assets = Arc::new(Mutex::new(HashMap::<String, Arc<Asset>>::new()));
        let server_assets = assets.clone();
        let task = tokio::spawn(async move {
            let assets = server_assets;
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else { break };
                        let assets = assets.clone();
                        connections.spawn(async move {
                            let mut request = Vec::new();
                            while !request.ends_with(b"\r\n\r\n") && request.len() < 16384 {
                                let Ok(byte) = stream.read_u8().await else { return };
                                request.push(byte);
                            }
                            let request = String::from_utf8_lossy(&request);
                            let path = request.split_whitespace().nth(1).unwrap_or("/");
                            let url = url::Url::parse(&format!("http://test{path}")).unwrap();
                            let query: HashMap<_,_> = url.query_pairs().into_owned().collect();
                            let token = query.get("token").cloned().unwrap_or_default();
                            let asset_token = if url.path().starts_with("/child-import-") && url.path().ends_with(".css") {
                                format!("{token}:{}", url.path())
                            } else { token.clone() };
                            let asset = assets.lock().entry(asset_token).or_default().clone();
                            let mut cache = "no-store".to_owned();
                            let (mime, body) = match url.path() {
                                "/probe-worker.js" => ("text/javascript", include_str!("../fixtures/preload-consumption-worker.js").to_owned()),
                                "/probe-timing.js" => ("text/javascript", include_str!("../fixtures/preload-resource-timing.js").to_owned()),
                                "/font-timing-worker.js" => ("text/javascript", include_str!("../fixtures/stylesheet-font-timing-worker.js").to_owned()),
                                "/timing-style" => ("text/css", css_timing_styles(&token)),
                                "/timing-import" => ("text/css", format!("@import url('/timing-style?token={token}');")),
                                "/timing-css-reuse-frame" => ("text/html", "<!doctype html><iframe src='/timing-css-reuse'></iframe>".to_owned()),
                                "/timing-css-reuse" => ("text/html", r#"
                                    <!doctype html><head>
                                    <link rel="stylesheet" href="/timing-css-root?token=cacheable&amp;owner=head">
                                    <link rel="stylesheet" href="/timing-css-root?token=implicit&amp;owner=head">
                                    <link rel="stylesheet" href="/timing-css-root?token=no-store&amp;owner=head">
                                    <link id="vary-head" rel="stylesheet" href="/timing-css-root?token=vary&amp;owner=head">
                                    <style>@import "/timing-css-leaf?token=inline";</style>
                                    <script>globalThis.headStylesReady = true;</script>
                                    </head><body>
                                    <link rel="stylesheet" href="/timing-css-root?token=cacheable&amp;owner=body">
                                    <link rel="stylesheet" href="/timing-css-root?token=implicit&amp;owner=body">
                                    <link rel="stylesheet" href="/timing-css-root?token=no-store&amp;owner=body">
                                    <link id="vary-body" rel="stylesheet" href="/timing-css-root?token=vary&amp;owner=body">
                                    <style>@import "/timing-css-leaf?token=inline";</style>
                                "#.to_owned()),
                                "/timing-css-root" => ("text/css", format!("@import '/timing-css-leaf?token={token}';")),
                                "/timing-css-leaf" => {
                                    asset.count.fetch_add(1, Ordering::AcqRel);
                                    if token == "implicit" {
                                        cache.clear();
                                    } else if token != "no-store" {
                                        cache = "max-age=600".to_owned();
                                    }
                                    let owner = if request.lines().any(|line| {
                                        line.to_ascii_lowercase().starts_with("referer:") && line.ends_with("owner=body")
                                    }) { "body" } else { "head" };
                                    ("text/css", format!(".{owner} {{ color: red; }}"))
                                }
                                "/timing-header" => ("text/html", "<!doctype html><body>Header preload timing".to_owned()),
                                "/timing-parser-script-preloads-frame" => ("text/html", "<!doctype html><iframe src='/timing-parser-script-preloads'></iframe>".to_owned()),
                                "/timing-parser-script-preloads" => ("text/html", r#"
                                    <!doctype html><head>
                                    <link rel="preload" as="script" href="/probe-asset?token=classic&auto=1&delay=150&cache=">
                                    <script src="/probe-asset?token=classic&auto=1&delay=150&cache="></script>
                                    <link rel="preload" as="script" href="/probe-asset?token=defer&auto=1">
                                    <script defer src="/probe-asset?token=defer&auto=1"></script>
                                    <link rel="preload" as="script" crossorigin="anonymous" href="/probe-asset?token=cors&auto=1&delay=150">
                                    <script crossorigin src="/probe-asset?token=cors&auto=1&delay=150"></script>
                                    <link rel="preload" as="script" type="image/png" href="/probe-asset?token=unsupported&auto=1">
                                    <script defer src="/probe-asset?token=unsupported&auto=1"></script>
                                    </head><body>
                                "#.to_owned()),
                                "/timing-script-render-blocking-frame" => ("text/html", "<!doctype html><iframe src='/timing-script-render-blocking'></iframe>".to_owned()),
                                "/timing-script-render-blocking" => ("text/html", r#"
                                    <!doctype html><head>
                                    <script src="/probe-asset?token=head-classic&auto=1"></script>
                                    <script async src="/probe-asset?token=head-async&auto=1"></script>
                                    <script defer blocking="ReNdEr" src="/probe-asset?token=head-defer-explicit&auto=1"></script>
                                    <script>
                                        document.write('<script src="/probe-asset?token=head-docwrite&auto=1"><\/script>');
                                        const script = document.createElement("script");
                                        script.src = "/probe-asset?token=head-dynamic-explicit&auto=1";
                                        script.blocking = "render";
                                        document.head.append(script);
                                        script.removeAttribute("blocking");
                                    </script>
                                    </head><body>
                                    <script src="/probe-asset?token=body-classic&auto=1"></script>
                                    <script>
                                        const lateScript = document.createElement("script");
                                        lateScript.src = "/probe-asset?token=late-head-dynamic-explicit&auto=1";
                                        lateScript.blocking = "render";
                                        document.head.append(lateScript);
                                    </script>
                                "#.to_owned()),
                                "/timing-render-blocking" => ("text/html", r#"
                                    <!doctype html><head>
                                    <link rel="stylesheet" href="/child-import-root.css?token=render-blocking">
                                    <link rel="stylesheet" href="/probe-asset?token=print&as=style&auto=1" media="print">
                                    <style>@import "/probe-asset?token=inline&as=style&auto=1";</style>
                                    <script>
                                      const sheet = document.createElement('link');
                                      sheet.rel = 'stylesheet';
                                      sheet.href = '/probe-asset?token=explicit&as=style&auto=1';
                                      sheet.setAttribute('blocking', 'ReNdEr');
                                      document.head.append(sheet);
                                      sheet.removeAttribute('blocking');

                                      const adoptedUrl = '/probe-asset?token=adopted&as=style';
                                      const preload = document.createElement('link');
                                      preload.rel = 'preload';
                                      preload.as = 'style';
                                      preload.href = adoptedUrl;
                                      document.head.append(preload);
                                      for (const [token, url] of [
                                        ['adopted', adoptedUrl],
                                        ['header', '/probe-asset?token=header&as=style'],
                                      ]) {
                                        const consumer = document.createElement('link');
                                        consumer.rel = 'stylesheet';
                                        consumer.setAttribute('blocking', 'render');
                                        consumer.href = url;
                                        document.head.append(consumer);
                                        fetch('/probe-release?token=' + token);
                                      }
                                    </script>
                                    </head><body>
                                    <link rel="stylesheet" blocking="render"
                                          href="/probe-asset?token=body&as=style&auto=1">
                                    <script>
                                      const lateSheet = document.createElement('link');
                                      lateSheet.rel = 'stylesheet';
                                      lateSheet.href = '/probe-asset?token=late-head&as=style&auto=1';
                                      lateSheet.setAttribute('blocking', 'render');
                                      document.head.append(lateSheet);
                                    </script>
                                "#.to_owned()),
                                "/timing-page" => {
                                    let kind = query.get("kind").map(String::as_str).unwrap_or("inline");
                                    let style = match kind {
                                        "linked" => format!("<link rel='stylesheet' href='/timing-style?token={token}'>"),
                                        "imported" => format!("<link rel='stylesheet' href='/timing-import?token={token}'>"),
                                        "cross-linked" => {
                                            let port = stream.local_addr().unwrap().port();
                                            format!("<link rel='stylesheet' href='http://localhost:{port}/timing-style?token={token}'>")
                                        }
                                        "inline-base" => format!("<base href='/other-base/'><style>{}</style>", css_timing_styles(&token)),
                                        _ => format!("<style>{}</style>", css_timing_styles(&token)),
                                    };
                                    ("text/html", format!("<!doctype html>{style}<body>Resource timing font and image"))
                                }
                                "/timing-parent" => {
                                    let kind = query.get("kind").map(String::as_str).unwrap_or("inline");
                                    ("text/html", format!("<!doctype html><iframe src='/timing-page?kind={kind}&amp;token={token}'></iframe>"))
                                }
                                "/child-import-parent" => {
                                    let kind = query.get("kind").map(String::as_str).unwrap_or("linked");
                                    let scenario = query.get("scenario").map(String::as_str).unwrap_or("nested");
                                    ("text/html", format!("<!doctype html><iframe src='/child-import-page?kind={kind}&amp;token={token}&amp;scenario={scenario}'></iframe>"))
                                }
                                "/child-import-page" => {
                                    let kind = query.get("kind").map(String::as_str).unwrap_or("linked");
                                    let scenario = query.get("scenario").map(String::as_str).unwrap_or("nested");
                                    let root = format!("/child-import-root.css?token={token}&scenario={scenario}");
                                    let style = if kind == "inline" { format!("<style>@import url('{root}');</style>") }
                                        else { format!("<link rel='stylesheet' href='{root}'>") };
                                    let probe = r#"try { const rootSheet = document.styleSheets[0];
                                        const root = rootSheet.href ? rootSheet : rootSheet.cssRules[0].styleSheet;
                                        const imports = root ? Array.from(root.cssRules).filter(rule => rule.type === 3) : [];
                                        globalThis.parserSheetSnapshot = {root: !!root, branches: imports.length,
                                            children: imports.map(rule => {
                                                const branch = rule.styleSheet;
                                                const leafRule = branch && branch.cssRules[0];
                                                const leaf = leafRule && leafRule.styleSheet;
                                                return {branch: !!branch, leaf: !!leaf,
                                                    owner: !!branch && branch.ownerRule === rule && branch.parentStyleSheet === root,
                                                    leafOwner: !!leaf && leaf.ownerRule === leafRule && leaf.parentStyleSheet === branch,
                                                    text: leaf ? Array.from(leaf.cssRules).find(rule => rule.type === 1)?.cssText ?? null : null};
                                            })}; } catch (error) { globalThis.parserSheetSnapshot = {error: String(error)}; } parent.postMessage({childImportProbe: true, href: location.href}, '*');"#;
                                    ("text/html", format!("<!doctype html>{style}<script>{probe}</script><body>Child imports"))
                                }
                                "/child-import-root.css" | "/child-import-branch.css" | "/child-import-leaf.css" => {
                                    asset.count.fetch_add(1, Ordering::AcqRel);
                                    asset.started.notify_waiters();
                                    let scenario = query.get("scenario").map(String::as_str).unwrap_or("nested");
                                    if scenario == "delayed" && url.path() == "/child-import-branch.css" { asset.wait(true).await; }
                                    let body = match url.path() {
                                        "/child-import-root.css" => format!("@import url('/child-import-branch.css?token={token}&scenario={scenario}'); @import url('/child-import-branch.css?token={token}&scenario={scenario}'); .root {{ color: rgb(1, 2, 3); }}"),
                                        "/child-import-branch.css" => format!("@import url('/child-import-leaf.css?token={token}&scenario={scenario}'); .branch {{ color: rgb(4, 5, 6); }}"),
                                        _ if scenario == "cycle" => format!("@import url('/child-import-root.css?token={token}&scenario={scenario}'); .leaf {{ color: rgb(7, 8, 9); }}"),
                                        _ => ".leaf { color: rgb(7, 8, 9); }".to_owned(),
                                    };
                                    ("text/css", body)
                                }

                                "/probe-asset" | "/probe-font-final" | "/font-worker-asset" => {
                                    asset.count.fetch_add(1, Ordering::AcqRel);
                                    asset.started.notify_waiters();
                                    if !query.contains_key("auto") { asset.wait(true).await; }
                                    if let Some(delay) = query.get("delay").and_then(|delay| delay.parse().ok()) {
                                        tokio::time::sleep(Duration::from_millis(delay)).await;
                                    }
                                    cache = query.get("cache").cloned().unwrap_or(cache);
                                    if query.get("as").is_some_and(|kind| kind == "image") {
                                        ("image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'><rect width='1' height='1'/></svg>".to_owned())
                                    } else if query.get("as").is_some_and(|kind| kind == "style") {
                                        ("text/css", "body { --preload-value: loaded; }".to_owned())
                                    } else { ("text/javascript", SCRIPT.to_owned()) }
                                }
                                "/probe-started" | "/probe-release" | "/probe-stats" => {
                                    if url.path() == "/probe-started" { asset.wait(false).await; }
                                    if url.path() == "/probe-release" {
                                        asset.released.store(true, Ordering::Release);
                                        asset.release.notify_waiters();
                                    }
                                    ("application/json", serde_json::json!({"count":asset.count.load(Ordering::Acquire)}).to_string())
                                }
                                _ => ("text/html", "<!doctype html><body>preload consumption".to_owned()),
                            };
                            let font = matches!(url.path(), "/probe-asset" | "/probe-font-final" | "/font-worker-asset") && query.get("as").is_some_and(|kind| kind == "font");
                            let body = if font {
                                if query.contains_key("invalid") { b"\0\x01\0\0".to_vec() }
                                else { include_bytes!("../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec() }
                            } else { body.into_bytes() };
                            let mime = if font { "font/ttf" } else { mime };
                            let status = if url.path() == "/child-import-leaf.css" && query.get("scenario").is_some_and(|value| value == "invalid") {
                                "404"
                            } else { query.get("status").map(String::as_str).unwrap_or("200") };
                            let location = query.get("redirect").map(|url| format!("Location: {url}\r\n")).unwrap_or_default();
                            let origin = request.lines().find_map(|line| line.split_once(':').filter(|(name,_)| name.eq_ignore_ascii_case("Origin")).map(|(_,value)| value.trim())).unwrap_or("*");
                            let cors = if query.get("cors").is_some_and(|value| value == "none") { String::new() }
                                else { format!("Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\n") };
                            let policy = query.get("reportPolicy").map(|policy| format!("Content-Security-Policy-Report-Only: {policy}\r\n")).unwrap_or_default();
                            let link = if url.path() == "/timing-header" {
                                let kind = query.get("as").map(String::as_str).unwrap_or("script");
                                let source = query.get("source").map(String::as_str).unwrap_or("network");
                                let path = if source == "network" { "/probe-asset" } else { "/probe-worker-asset" };
                                format!("Link: <{path}?token={token}&as={kind}&source={source}&auto=1>; rel=preload; as={kind}\r\n")
                            } else if url.path() == "/timing-render-blocking" {
                                "Link: </probe-asset?token=header&as=style>; rel=preload; as=style\r\n".to_owned()
                            } else { String::new() };
                            let vary = if url.path() == "/timing-css-leaf" && token == "vary" {
                                "Vary: Referer\r\n"
                            } else {
                                ""
                            };
                            let cache_header = if cache.is_empty() {
                                String::new()
                            } else {
                                format!("Cache-Control: {cache}\r\n")
                            };
                            let response = format!("HTTP/1.1 {status} OK\r\nContent-Type: {mime}\r\n{cache_header}{cors}{location}{policy}{link}{vary}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = stream.write_all(response.as_bytes()).await;
                            let _ = stream.write_all(&body).await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Ok(Self {
            origin,
            task,
            assets,
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn preload_resource_timings_retain_the_initiator_through_consumption() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    for realm in ["main", "child"] {
        let mut page = browser.fetch(&server.origin).await?;
        let expression = format!(
            r#"(async () => {{
                let target = window;
                if ({realm:?} === 'child') {{
                    const frame = document.createElement('iframe');
                    frame.src = '/?preload-timing-child';
                    await new Promise(resolve => {{ frame.onload = resolve; document.body.append(frame); }});
                    target = frame.contentWindow;
                }}
                const script = target.document.createElement('script');
                script.src = '/probe-timing.js?realm=' + {realm:?};
                await new Promise((resolve, reject) => {{
                    script.onload = resolve; script.onerror = reject;
                    target.document.body.append(script);
                }});
                return JSON.stringify(await target.preloadResourceTimingResult);
            }})()"#,
        );
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(&expression, true),
        )
        .await??;
        let value: serde_json::Value = serde_json::from_str(
            result["value"]
                .as_str()
                .context("preload resource timing results")?,
        )?;
        assert_eq!(
            value["rows"].as_array().unwrap().len(),
            20,
            "{realm}: {value}"
        );
        assert_eq!(
            value["failures"],
            serde_json::json!([]),
            "preloads must retain their own initiating source and one network timing: {realm}: {value}"
        );
        assert_eq!(
            value["swRows"].as_array().unwrap().len(),
            5,
            "{realm}: {value}"
        );
        assert_eq!(
            value["swFailures"],
            serde_json::json!([]),
            "SW responses must hide the source while network fallback retains it: {realm}: {value}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn response_header_preload_timings_retain_the_request_document() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut setup = browser.fetch(&server.origin).await?;
    tokio::time::timeout(Duration::from_secs(30), setup.evaluate_runtime_expression_with_await_async(
        r#"(async () => {
            const controlled = navigator.serviceWorker.controller ? Promise.resolve() :
                new Promise(resolve => navigator.serviceWorker.addEventListener('controllerchange', resolve, {once: true}));
            await navigator.serviceWorker.register('/probe-worker.js');
            await navigator.serviceWorker.ready;
            await controlled;
        })()"#, true)).await??;
    for source in ["network", "default", "basic"] {
        for kind in ["script", "style"] {
            let document_url = format!(
                "{}/timing-header?token=header-{source}-{kind}&as={kind}&source={source}",
                server.origin
            );
            let mut page = browser.fetch(&document_url).await?;
            let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(
                r#"new Promise(resolve => {
                    const read = entries => {
                        const entry = entries.find(entry => entry.name.includes('/probe-asset?') || entry.name.includes('/probe-worker-asset?'));
                        if (!entry) return false;
                        resolve(JSON.stringify({type: entry.initiatorType, source: entry.initiatorUrl,
                            encoded: entry.encodedBodySize, end: entry.responseEnd}));
                        return true;
                    };
                    if (!read(performance.getEntriesByType('resource'))) {
                        const observer = new PerformanceObserver(list => {
                            if (read(list.getEntries())) observer.disconnect();
                        });
                        observer.observe({type: 'resource', buffered: true});
                    }
                })"#,
                true,
            ),
        )
        .await??;
            let value: serde_json::Value = serde_json::from_str(
                result["value"]
                    .as_str()
                    .context("header preload resource timing")?,
            )?;
            assert_eq!(value["type"], "link", "{kind}: {value}");
            assert_eq!(
                value["source"],
                if source == "network" {
                    &document_url
                } else {
                    ""
                },
                "header preload must retain its Document only for network fallback: {source}/{kind}: {value}"
            );
            assert!(
                value["encoded"].as_u64().is_some_and(|bytes| bytes > 0),
                "{value}"
            );
            assert!(
                value["end"].as_f64().is_some_and(|end| end > 0.0),
                "{value}"
            );
            assert_eq!(
                server
                    .assets
                    .lock()
                    .get(&format!("header-{source}-{kind}"))
                    .map(|asset| asset.count.load(Ordering::Acquire)),
                Some(if source == "default" { 0 } else { 1 }),
                "header preload must count actual network requests: {source}/{kind}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn parser_scripts_consume_matching_document_preloads() -> Result<()> {
    for path in [
        "timing-parser-script-preloads",
        "timing-parser-script-preloads-frame",
    ] {
        let server = PreloadServer::spawn().await?;
        let browser = Browser::new(AppConfig::default())?;
        let mut page = browser.fetch(&format!("{}/{path}", server.origin)).await?;
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(
                r#"(async () => {
                    const target = document.querySelector('iframe')?.contentWindow ?? window;
                    if (target.document.readyState !== 'complete') {
                        await new Promise(resolve => target.addEventListener('load', resolve, {once: true}));
                    }
                    const links = target.document.querySelectorAll('link[href*="token=classic"], link[href*="token=defer"]');
                    await Promise.all(Array.from(links, original => new Promise((resolve, reject) => {
                        const link = original.cloneNode();
                        link.onload = resolve;
                        link.onerror = reject;
                        original.replaceWith(link);
                    })));
                    const timings = target.performance.getEntriesByType('resource').flatMap(entry => {
                        const url = new URL(entry.name);
                        return url.pathname === '/probe-asset'
                            ? [[url.searchParams.get('token'), entry.initiatorType, entry.renderBlockingStatus]]
                            : [];
                    }).sort();
                    return JSON.stringify([target.preloadExecuted, timings]);
                })()"#,
                true,
            ),
        )
        .await??;
        let (executions, timings): (usize, Vec<(String, String, String)>) =
            serde_json::from_str(result["value"].as_str().context("parser preload timings")?)?;
        assert_eq!(executions, 4, "{path}");
        assert_eq!(
            timings
                .iter()
                .map(|(name, initiator, status)| (
                    name.as_str(),
                    initiator.as_str(),
                    status.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                ("classic", "link", "blocking"),
                ("cors", "link", "blocking"),
                ("defer", "link", "non-blocking"),
                ("defer", "link", "non-blocking"),
                ("unsupported", "script", "non-blocking"),
            ],
            "{path}",
        );
        let assets = server.assets.lock();
        for (token, count) in [
            ("classic", 1),
            ("cors", 1),
            ("defer", 2),
            ("unsupported", 1),
        ] {
            assert_eq!(
                assets[token].count.load(Ordering::Acquire),
                count,
                "{path} {token}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn resource_timing_retains_script_render_blocking_at_preparation() -> Result<()> {
    for child in [false, true] {
        let server = PreloadServer::spawn().await?;
        let browser = Browser::new(AppConfig::default())?;
        let path = if child {
            "timing-script-render-blocking-frame"
        } else {
            "timing-script-render-blocking"
        };
        let mut page = browser.fetch(&format!("{}/{path}", server.origin)).await?;
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(
                r#"(async () => {
                    const target = document.querySelector('iframe')?.contentWindow ?? window;
                    if (target.document.readyState !== 'complete') {
                        await new Promise(resolve => target.addEventListener('load', resolve, {once: true}));
                    }
                    return JSON.stringify(target.performance.getEntriesByType('resource').flatMap(entry => {
                        const url = new URL(entry.name);
                        return url.pathname === '/probe-asset'
                            ? [[url.searchParams.get('token'), entry.renderBlockingStatus]]
                            : [];
                    }).sort());
                })()"#,
                true,
            ),
        ).await??;
        let timings: Vec<(String, String)> = serde_json::from_str(
            result["value"]
                .as_str()
                .context("script render-blocking timings")?,
        )?;
        assert_eq!(
            timings
                .iter()
                .map(|(name, status)| (name.as_str(), status.as_str()))
                .collect::<Vec<_>>(),
            [
                ("body-classic", "non-blocking"),
                ("head-async", "non-blocking"),
                ("head-classic", "blocking"),
                ("head-defer-explicit", "blocking"),
                ("head-docwrite", "blocking"),
                ("head-dynamic-explicit", "blocking"),
                ("late-head-dynamic-explicit", "non-blocking"),
            ],
            "{path}",
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_import_timing_reuses_same_document_cache_variants() -> Result<()> {
    for path in ["timing-css-reuse", "timing-css-reuse-frame"] {
        let server = PreloadServer::spawn().await?;
        let browser = Browser::new(AppConfig::default())?;
        let mut page = browser.fetch(&format!("{}/{path}", server.origin)).await?;
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(
                r#"(async () => {
                    const target = document.querySelector('iframe')?.contentWindow ?? window;
                    if (target.document.readyState !== 'complete') {
                        await new Promise(resolve => target.addEventListener('load', resolve, {once: true}));
                    }
                    const rows = target.performance.getEntriesByType('resource').flatMap(entry => {
                        const url = new URL(entry.name);
                        return url.pathname === '/timing-css-leaf'
                            ? [[url.searchParams.get('token'), entry.renderBlockingStatus,
                                entry.initiatorType === 'css' && entry.responseEnd >= entry.startTime && entry.responseEnd > 0]]
                            : [];
                    }).sort();
                    const variants = ['vary-head', 'vary-body'].map(id =>
                        target.document.getElementById(id).sheet.cssRules[0].styleSheet.cssRules[0].selectorText);
                    return JSON.stringify({rows, variants});
                })()"#,
                true,
            ),
        )
        .await??;
        let report: serde_json::Value =
            serde_json::from_str(result["value"].as_str().context("CSS import timings")?)?;
        assert_eq!(
            report["rows"],
            serde_json::json!([
                ["cacheable", "blocking", true],
                ["implicit", "blocking", true],
                ["inline", "blocking", true],
                ["no-store", "blocking", true],
                ["no-store", "non-blocking", true],
                ["vary", "blocking", true],
                ["vary", "non-blocking", true],
            ]),
            "{path}: {report}",
        );
        assert_eq!(
            report["variants"],
            serde_json::json!([".head", ".body"]),
            "{path}"
        );
        let assets = server.assets.lock();
        for (token, count) in [
            ("cacheable", 1),
            ("implicit", 1),
            ("inline", 1),
            ("no-store", 2),
            ("vary", 2),
        ] {
            assert_eq!(
                assets[token].count.load(Ordering::Acquire),
                count,
                "{path} {token}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn resource_timing_retains_stylesheet_render_blocking_at_admission() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut page = tokio::time::timeout(
        Duration::from_secs(30),
        browser.fetch(&format!("{}/timing-render-blocking", server.origin)),
    )
    .await??;
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        page.evaluate_runtime_expression_with_await_async(
            r#"(async () => {
                if (document.readyState !== 'complete') {
                    await new Promise(resolve => addEventListener('load', resolve, {once: true}));
                }
                return JSON.stringify(performance.getEntriesByType('resource').flatMap(entry => {
                    const url = new URL(entry.name);
                    if (url.pathname === '/probe-release') return [];
                    const key = url.pathname === '/probe-asset'
                        ? url.searchParams.get('token') : url.pathname;
                    return [[key, entry.renderBlockingStatus]];
                }).sort());
            })()"#,
            true,
        ),
    )
    .await??;
    let timings: Vec<(String, String)> = serde_json::from_str(
        result["value"]
            .as_str()
            .context("stylesheet render-blocking timings")?,
    )?;
    let expected = [
        ("/child-import-branch.css", "blocking"),
        ("/child-import-leaf.css", "blocking"),
        ("/child-import-root.css", "blocking"),
        ("adopted", "blocking"),
        ("body", "non-blocking"),
        ("explicit", "blocking"),
        ("header", "blocking"),
        ("inline", "blocking"),
        ("late-head", "non-blocking"),
        ("print", "non-blocking"),
    ];
    assert_eq!(
        timings
            .iter()
            .map(|(name, status)| (name.as_str(), status.as_str()))
            .collect::<Vec<_>>(),
        expected,
    );
    for token in ["adopted", "header", "inline"] {
        let requests = server.assets.lock()[token].count.load(Ordering::Acquire);
        assert_eq!(requests, 1, "{token} must reuse the single preload request");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_fonts_report_their_timing_in_the_request_document() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut failures = Vec::new();
    for realm in ["main", "child"] {
        for kind in [
            "inline",
            "inline-base",
            "linked",
            "imported",
            "cross-linked",
        ] {
            let token = format!("{realm}-{kind}");
            let path = if realm == "child" {
                "timing-parent"
            } else {
                "timing-page"
            };
            let mut page = browser
                .fetch(&format!(
                    "{}/{path}?kind={kind}&token={token}",
                    server.origin
                ))
                .await?;
            let result = tokio::time::timeout(
                Duration::from_secs(30),
                page.evaluate_runtime_expression_with_await_async(
                    r#"(async () => {
                        const frame = document.querySelector('iframe');
                        if (frame && frame.contentDocument.readyState !== 'complete') {
                            await new Promise(resolve => frame.addEventListener('load', resolve, {once: true}));
                        }
                        const target = frame ? frame.contentWindow : window;
                        await target.document.fonts.ready;
                        const rows = target.performance.getEntriesByType('resource').filter(entry =>
                            entry.name.includes('/probe-asset?')).map(entry => ({
                                name: entry.name, type: entry.initiatorType, source: entry.initiatorUrl,
                                encoded: entry.encodedBodySize, end: entry.responseEnd
                            }));
                        return JSON.stringify({rows, outer: frame ? performance.getEntriesByType('resource').filter(
                            entry => entry.name.includes('/probe-asset?')).length : 0,
                            documentURL: target.document.URL, frameURL: frame ? frame.src : null,
                            ready: target.document.readyState, fonts: Array.from(target.document.fonts).map(face => ({family: face.family, status: face.status})),
                            sheets: Array.from(target.document.styleSheets).map(sheet => {try {return {href: sheet.href, rules: Array.from(sheet.cssRules).map(rule => ({text: rule.cssText, imported: rule.styleSheet ? {href: rule.styleSheet.href, rules: Array.from(rule.styleSheet.cssRules).map(child => child.cssText)} : null}))}} catch(error) {return {error: String(error)}}})});
                    })()"#,
                    true,
                ),
            ).await??;
            let value: serde_json::Value = serde_json::from_str(
                result["value"]
                    .as_str()
                    .context("completed stylesheet font timing")?,
            )?;
            let rows = value["rows"]
                .as_array()
                .context("stylesheet subresource timing rows")?;
            let requests = ["font"].map(|resource| {
                server
                    .assets
                    .lock()
                    .get(&format!("{token}-{resource}"))
                    .map(|asset| asset.count.load(Ordering::Acquire))
                    .unwrap_or(0)
            });
            let source = match kind {
                "linked" | "imported" => format!("{}/timing-style?token={token}", server.origin),
                "cross-linked" => String::new(),
                _ => format!("{}/timing-page?kind={kind}&token={token}", server.origin),
            };
            let invalid = requests != [1]
                || rows.len() != 1
                || value["outer"] != 0
                || rows.iter().any(|row| {
                    row["type"] != "css"
                        || row["source"] != source
                        || row["encoded"].as_u64().is_none_or(|bytes| bytes == 0)
                        || !row["end"].as_f64().is_some_and(|end| end > 0.0)
                });
            if invalid {
                failures.push(serde_json::json!({"realm":realm,"kind":kind,
                    "requests":requests,"expectedSource":source,"result":value}));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "CSS fonts must report one real fetch in their requesting Document: {failures:#?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_font_timings_hide_service_worker_sources_but_keep_network_fallback()
-> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    for realm in ["main", "child"] {
        let mut page = browser.fetch(&server.origin).await?;
        let script = format!(
            r#"(async () => {{
            await navigator.serviceWorker.register('/font-timing-worker.js', {{scope: '/'}});
            if (!navigator.serviceWorker.controller) {{
                await new Promise(resolve => navigator.serviceWorker.addEventListener(
                    'controllerchange', resolve, {{once: true}}));
            }}
            let target = window;
            if ({realm:?} === 'child') {{
                const frame = document.createElement('iframe');
                frame.src = '/?font-timing-child';
                const loaded = new Promise(resolve => frame.addEventListener('load', resolve, {{once: true}}));
                document.body.append(frame);
                await loaded;
                target = frame.contentWindow;
            }}
            const rows = [];
            for (const source of ['synthetic', 'basic', 'fallback']) {{
                const token = {realm:?} + '-' + source;
                const family = 'FontTiming-' + token;
                const url = '/font-worker-asset?as=font&auto=1&source=' + source + '&token=' + token;
                const timing = new Promise(resolve => {{
                    const observer = new target.PerformanceObserver(list => {{
                        const entry = list.getEntries().find(entry => entry.name.endsWith(url));
                        if (entry) {{ observer.disconnect(); resolve(entry); }}
                    }});
                    observer.observe({{type: 'resource', buffered: true}});
                }});
                const style = target.document.createElement('style');
                style.textContent = '@font-face {{font-family: ' + family + '; src: url("' + url + '");}} body {{font-family: ' + family + ';}}';
                target.document.head.append(style);
                const entry = await timing;
                await target.document.fonts.ready;
                const faces = Array.from(target.document.fonts).filter(face => face.family === family);
                rows.push({{source, type: entry.initiatorType, initiator: entry.initiatorUrl,
                    end: entry.responseEnd, count: target.performance.getEntriesByName(entry.name).length,
                    loaded: faces.length === 1 && faces[0].status === 'loaded',
                    outer: target === window ? 0 : performance.getEntriesByName(entry.name).length}});
            }}
            return JSON.stringify({{rows, documentURL: target.document.URL,
                counts: await (await target.fetch('/font-worker-counts')).json()}});
        }})()"#
        );
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(&script, true),
        )
        .await??;
        let value: serde_json::Value = serde_json::from_str(
            result["value"]
                .as_str()
                .context("stylesheet font service worker timing")?,
        )?;
        let rows = value["rows"].as_array().context("font timing rows")?;
        assert_eq!(rows.len(), 3, "{realm}: {value}");
        for row in rows {
            let source = row["source"].as_str().context("font response source")?;
            assert!(
                row["type"] == "css"
                    && row["count"] == 1
                    && row["outer"] == 0
                    && row["loaded"] == true
                    && row["end"].as_f64().is_some_and(|end| end > 0.0),
                "one completed CSS font timing in its requesting Document: {realm}: {value}"
            );
            assert_eq!(
                row["initiator"],
                if source == "fallback" {
                    value["documentURL"].clone()
                } else {
                    serde_json::Value::String(String::new())
                },
                "only network fallback exposes its inline stylesheet Document: {realm}: {value}"
            );
            let token = format!("{realm}-{source}");
            assert_eq!(
                value["counts"][&token], 1,
                "one worker fetch event: {value}"
            );
            assert_eq!(
                server
                    .assets
                    .lock()
                    .get(&token)
                    .map(|asset| asset.count.load(Ordering::Acquire)),
                Some(1),
                "one actual font request: {realm}/{source}"
            );
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_parser_stylesheet_imports_finish_before_following_scripts() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let mut failures = Vec::new();
    for kind in ["linked", "inline"] {
        for scenario in ["nested", "cycle", "invalid"] {
            let token = format!("parser-{kind}-{scenario}");
            let mut page = tokio::time::timeout(
                Duration::from_secs(30),
                browser.fetch(&format!(
                    "{}/child-import-parent?kind={kind}&token={token}&scenario={scenario}",
                    server.origin
                )),
            )
            .await??;
            let result = page.evaluate_runtime_expression_with_await_async(
            "JSON.stringify(document.querySelector('iframe').contentWindow.parserSheetSnapshot ?? {error: 'parser script did not publish a snapshot'})", true).await?;
            let value: serde_json::Value = serde_json::from_str(
                result["value"]
                    .as_str()
                    .context("child parser import snapshot")?,
            )?;
            let requests = ["root", "branch", "leaf"].map(|name| {
                server
                    .assets
                    .lock()
                    .get(&format!("{token}:/child-import-{name}.css"))
                    .map(|asset| asset.count.load(Ordering::Acquire))
                    .unwrap_or(0)
            });
            let children = value["children"].as_array().cloned().unwrap_or_default();
            let expected_text = if scenario == "invalid" {
                serde_json::Value::Null
            } else {
                serde_json::json!(".leaf { color: rgb(7, 8, 9); }")
            };
            if requests != [1, 1, 1]
                || value["root"] != true
                || value["branches"] != 2
                || children.len() != 2
                || children.iter().any(|row| {
                    row["branch"] != true
                        || row["leaf"] != true
                        || row["owner"] != true
                        || row["leafOwner"] != true
                        || row["text"] != expected_text
                })
            {
                failures.push(serde_json::json!({"kind":kind,"scenario":scenario,"requests":requests,"snapshot":value}));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "parser imports must be fetched once and installed before child scripts: {}",
        serde_json::to_string(&failures)?
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn child_parser_imports_hold_scripts_and_frame_load_until_the_graph_finishes() -> Result<()> {
    let server = PreloadServer::spawn().await?;
    let browser = Browser::new(AppConfig::default())?;
    let probe = include_str!("../fixtures/child-stylesheet-imports-pending.js");
    for kind in ["linked", "inline"] {
        let mut page = browser.fetch(&server.origin).await?;
        let value = tokio::time::timeout(
            Duration::from_secs(30),
            page.evaluate_runtime_expression_with_await_async(
                &format!("({probe})({kind:?}).then(JSON.stringify)"),
                true,
            ),
        )
        .await??;
        let value: serde_json::Value =
            serde_json::from_str(value["value"].as_str().context("pending import result")?)?;
        assert_eq!(
            value["before"],
            serde_json::json!({"loaded":false,"parserMessages":0}),
            "{kind}: {value}"
        );
        assert_eq!(value["loaded"], true, "{kind}: {value}");
        assert_eq!(value["parserMessages"], 1, "{kind}: {value}");
        assert_eq!(value["snapshot"]["branches"], 2, "{kind}: {value}");
        assert!(
            value["snapshot"]["children"]
                .as_array()
                .context("loaded imports")?
                .iter()
                .all(|row| row["leaf"] == true && row["owner"] == true && row["leafOwner"] == true),
            "{kind}: {value}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_preloads_supply_pending_and_completed_consumers_and_integrity_failures()
-> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&server.origin).await?;
    let probe = include_str!("../fixtures/preload-consumption-style.js");
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        page.evaluate_runtime_expression_with_await_async(
            &format!("({probe})().then(JSON.stringify)"),
            true,
        ),
    )
    .await??;
    let value: serde_json::Value = serde_json::from_str(
        result["value"]
            .as_str()
            .context("stylesheet preload consumption results")?,
    )?;
    assert_eq!(value["rows"].as_array().unwrap().len(), 72);
    assert_eq!(value["failures"], serde_json::json!([]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_preload_consumption_preserves_service_worker_filters_without_redispatch()
-> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&server.origin).await?;
    let probe = include_str!("../fixtures/preload-consumption-style-sw.js");
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        page.evaluate_runtime_expression_with_await_async(
            &format!("({probe})().then(JSON.stringify)"),
            true,
        ),
    )
    .await??;
    let value: serde_json::Value = serde_json::from_str(
        result["value"]
            .as_str()
            .context("Service Worker stylesheet preload results")?,
    )?;
    assert_eq!(value["rows"].as_array().unwrap().len(), 24);
    assert_eq!(value["failures"], serde_json::json!([]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn document_preloads_supply_pending_and_completed_consumers_including_failed_integrity()
-> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&server.origin).await?;
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        page.evaluate_runtime_expression_with_await_async(
            &format!("({PROBE})().then(JSON.stringify)"),
            true,
        ),
    )
    .await??;
    let value: serde_json::Value = serde_json::from_str(
        result["value"]
            .as_str()
            .context("preload consumption results")?,
    )?;
    assert_eq!(value["basic"]["rows"].as_array().unwrap().len(), 24);
    assert_eq!(value["integrity"]["rows"].as_array().unwrap().len(), 40);
    assert_eq!(value["basic"]["failures"], serde_json::json!([]));
    assert_eq!(value["integrity"]["failures"], serde_json::json!([]));
    assert_eq!(value["basic"]["executions"], 12);
    assert_eq!(value["oneShot"], serde_json::json!([1, 2, 2, 3]));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn document_preload_consumption_preserves_service_worker_filters_without_redispatch()
-> Result<()> {
    let server = PreloadServer::spawn().await?;
    let mut config = AppConfig::default();
    config.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let browser = Browser::new(config)?;
    let mut page = browser.fetch(&server.origin).await?;
    let probe = include_str!("../fixtures/preload-consumption-sw.js");
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        page.evaluate_runtime_expression_with_await_async(
            &format!("({probe})().then(JSON.stringify)"),
            true,
        ),
    )
    .await??;
    let value: serde_json::Value = serde_json::from_str(
        result["value"]
            .as_str()
            .context("Service Worker consumption results")?,
    )?;
    assert_eq!(value["rows"].as_array().unwrap().len(), 16);
    assert_eq!(value["failures"], serde_json::json!([]));
    Ok(())
}
