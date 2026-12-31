//! Exercise the real loopback transport, renderer and GPUI-facing BGRA buffers.
use super::*;
use futures_util::{SinkExt, StreamExt};
use moli_core::protocol_types::navigation::NETWORK_ERROR_PAGE_URL;
use serde_json::{Value, json};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

struct Client {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    events: Vec<Value>,
    next_id: u64,
}

impl Client {
    async fn connect(endpoint: impl IntoClientRequest + Unpin) -> Result<Self> {
        let (socket, _) = connect_async(endpoint).await?;
        Ok(Self {
            socket,
            events: vec![],
            next_id: 0,
        })
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let command = json!({"method":method,"id":self.next_id,"params":params});
        self.socket
            .send(Message::Text(command.to_string().into()))
            .await?;
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(message) = self.socket.next().await {
                let message: Value = serde_json::from_slice(&message?.into_data())?;
                if message["id"] == self.next_id {
                    anyhow::ensure!(message.get("error").is_none(), "{method} failed: {message}");
                    return Ok(message["result"].clone());
                }
                self.events.push(message);
            }
            anyhow::bail!("closed during {method}")
        })
        .await
        .with_context(|| format!("waiting for {method}"))?
    }

    async fn eval(&mut self, expression: &str) -> Result<Value> {
        Ok(self
            .call(
                "Runtime.evaluate",
                json!({"expression":expression,"returnByValue":true}),
            )
            .await?["result"]["value"]
            .clone())
    }

    async fn source_while_paused(&mut self, params: Value) -> Result<Value> {
        self.call("Debugger.enable", json!({})).await?;
        self.eval("setTimeout(() => { debugger; }, 0)").await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.events.iter().any(|e| e["method"] == "Debugger.paused") {
                let frame = self.socket.next().await.context("closed before pause")??;
                self.events
                    .push(serde_json::from_slice(&frame.into_data())?);
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("waiting for debugger pause")??;
        let result = self.call("Page.getResourceContent", params).await;
        self.call("Debugger.resume", json!({})).await?;
        result
    }

    async fn reload_displayed_tab(
        &mut self,
        tab: &TabConnection,
    ) -> Result<RendererDocumentLifecycleIdentity> {
        let previous = tab
            .viewport
            .read(|frame| frame.document)
            .context("missing displayed document")?;
        let mut frames = tab.viewport.subscribe();
        self.call("Page.reload", json!({})).await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some((document, true)) = tab
                    .viewport
                    .read(|frame| (frame.document, frame.pixels.is_some()))
                    && document != previous
                {
                    return Ok(document);
                }
                frames.changed().await?;
            }
        })
        .await?
    }
}

fn endpoint(profile: &tempfile::TempDir) -> Result<(u16, String)> {
    let discovery = fs::read_to_string(profile.path().join("DevToolsActivePort"))?;
    let (port, path) = discovery
        .split_once('\n')
        .context("DevToolsActivePort format")?;
    Ok((port.parse()?, format!("ws://127.0.0.1:{port}{path}")))
}

async fn attach_created_target(
    host: &BrowserHost,
    events: &mut mpsc::UnboundedReceiver<BrowserEvent>,
    expected: &str,
) -> Result<TabConnection> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.recv().await {
            if let BrowserEvent::OpenTarget(target, window, activate) = event {
                assert!(activate);
                assert_eq!(target, expected);
                return host.attach_target(target, window);
            }
        }
        anyhow::bail!("missing tab")
    })
    .await?
}

#[tokio::test]
async fn sources_reads_the_original_native_document_while_paused() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        Some(60),
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/news/article/", listener.local_addr()?);
    let html = format!(
        "<!DOCTYPE html>\n<title>Original 文档</title>\n<!--{}-->\n<script>document.title = 'Changed'</script>",
        "x".repeat(360_000)
    );
    navigate(&tab, &url)?;
    let mut socket = accept_navigation(&listener, "/news/article/").await?;
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: max-age=3600\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        html.len()
    );
    socket.write_all(head.as_bytes()).await?;
    socket.write_all(html.as_bytes()).await?;
    socket.shutdown().await?;
    drop(listener);
    wait_for_navigation(&tab, &url, "Changed").await?;
    wait_for_address_bar_completion(&mut tab).await?;

    // Attach after address-bar navigation, with no Network agent or live server.
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    client.call("Page.enable", json!({})).await?;
    let tree = client.call("Page.getResourceTree", json!({})).await?;
    let frame = &tree["frameTree"]["frame"];
    assert_eq!(frame["url"], url);
    let params = json!({"frameId":frame["id"], "url":frame["url"]});
    let matches = client
        .call(
            "Page.searchInResource",
            json!({
                "frameId":frame["id"], "url":frame["url"], "query":"Original"
            }),
        )
        .await?;
    assert_eq!(
        matches["result"],
        json!([{"lineNumber":1,"lineContent":"<title>Original 文档</title>"}])
    );

    let result = client.source_while_paused(params.clone()).await?;
    assert_eq!(result["base64Encoded"], false);
    assert!(
        result["content"] == html,
        "expected the unmodified response body"
    );
    assert_eq!(client.eval("document.title").await?, "Changed");

    // A second tab loads from an existing cache entry with the server gone.
    let mut cached_tab = host.open_tab()?;
    navigate(&cached_tab, &url)?;
    wait_for_navigation(&cached_tab, &url, "Changed").await?;
    wait_for_address_bar_completion(&mut cached_tab).await?;
    let cached_target = cached_tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut cached_client = Client::connect(format!(
        "ws://127.0.0.1:{port}/devtools/page/{cached_target}"
    ))
    .await?;
    cached_client.call("Page.enable", json!({})).await?;
    let cached_params = json!({"frameId":cached_target, "url":url});
    let cached = cached_client
        .call("Page.getResourceContent", cached_params.clone())
        .await?;
    assert!(cached["content"] == html);

    // Late attachment must not leave a second copy pinned to the document.
    client.call("Network.clearBrowserCache", json!({})).await?;
    for (session, request) in [
        (&mut client, params.clone()),
        (&mut cached_client, cached_params),
    ] {
        let error = session
            .call("Page.getResourceContent", request)
            .await
            .err()
            .context("unexpected retained source")?;
        assert!(
            error.to_string().contains("Reload the page in DevTools"),
            "{error}"
        );
    }

    let next = "data:text/html,<title>Next</title>";
    navigate(&tab, next)?;
    wait_for_navigation(&tab, next, "Next").await?;
    let error = client
        .call("Page.getResourceContent", params)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("No resource with given URL found"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn native_error_documents_show_the_failed_destination_in_the_address_bar_and_history()
-> Result<()> {
    const EMPTY_404: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    for (start, destination, reload_via_cdp) in [
        ("/empty", "/empty", false),
        ("/redirect", "/missing", false),
        ("/empty", "/empty", true),
        ("/redirect", "/missing", true),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let mut tab = host.open_tab()?;
        let visible_url = format!("{origin}{destination}");
        navigate(&tab, format!("{origin}{start}"))?;
        let mut socket = accept_navigation(&listener, start).await?;
        if start != destination {
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            socket.shutdown().await?;
            socket = accept_navigation(&listener, destination).await?;
        }
        socket.write_all(EMPTY_404).await?;
        socket.shutdown().await?;
        let first_error = wait_for_navigation(&tab, &visible_url, "127.0.0.1").await?;
        wait_for_address_bar_completion(&mut tab).await?;

        let target = tab
            .state
            .borrow()
            .target_id
            .clone()
            .context("missing target")?;
        let mut client =
            Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
        assert_eq!(
            client.eval("[location.href, location.origin]").await?,
            json!([NETWORK_ERROR_PAGE_URL, "null"])
        );
        let tree = client.call("Page.getFrameTree", json!({})).await?;
        let frame = &tree["frameTree"]["frame"];
        assert_eq!(frame["url"], NETWORK_ERROR_PAGE_URL);
        assert_eq!(frame["unreachableUrl"], visible_url);
        let history = client.call("Page.getNavigationHistory", json!({})).await?;
        let current = history["currentIndex"].as_u64().context("history index")? as usize;
        assert_eq!(history["entries"][current]["url"], visible_url);

        if reload_via_cdp {
            // The second error has the same title and URL. Wait for its own
            // Document before retrying it from the address bar.
            tokio::try_join!(client.call("Page.reload", json!({})), async {
                let mut socket = accept_navigation(&listener, destination).await?;
                socket.write_all(EMPTY_404).await?;
                socket.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            })?;
            tokio::time::timeout(
                Duration::from_secs(5),
                tab.state.wait_for(|state| {
                    state.error.is_some()
                        || state
                            .document
                            .is_some_and(|document| document != first_error)
                }),
            )
            .await??;
            wait_for_navigation(&tab, &visible_url, "127.0.0.1").await?;
            wait_for_address_bar_completion(&mut tab).await?;
            let tree = client.call("Page.getFrameTree", json!({})).await?;
            assert_eq!(tree["frameTree"]["frame"]["unreachableUrl"], visible_url);
        }

        // Retrying either failed Document must preserve the history item.
        tab.commands.send(TabCommand::Navigate(None))?;
        let socket = accept_navigation(&listener, destination).await?;
        finish_navigation(socket, &tab, &visible_url).await?;
        wait_for_address_bar_completion(&mut tab).await?;
        assert_eq!(client.eval("location.href").await?, visible_url);
        let tree = client.call("Page.getFrameTree", json!({})).await?;
        assert!(tree["frameTree"]["frame"].get("unreachableUrl").is_none());
        let retried = client.call("Page.getNavigationHistory", json!({})).await?;
        assert_eq!(retried["currentIndex"], history["currentIndex"]);
        assert_eq!(retried["entries"][current]["url"], visible_url);
    }
    Ok(())
}

#[tokio::test]
async fn sources_reads_native_svg_from_cache_and_inspected_response() -> Result<()> {
    check_native_svg_sources(br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#, "svg").await
}

#[tokio::test]
async fn sources_keeps_native_svg_source_when_invalid_bytes_produce_a_parser_error() -> Result<()> {
    check_native_svg_sources(
        b"<svg xmlns=\"http://www.w3.org/2000/svg\">bad byte \xff</svg>",
        "parsererror",
    )
    .await
}

async fn check_native_svg_sources(svg: &[u8], expected_root: &str) -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        Some(60),
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let load = async |tab: &mut TabConnection, path: &str, cache: &str| {
        let url = format!("http://{}{path}", listener.local_addr()?);
        let mut source =
            format!("<?xml version=\"1.0\"?>\n<!-- Original 文档 {path} -->\n").into_bytes();
        source.extend_from_slice(svg);
        navigate(tab, &url)?;
        let mut socket = accept_navigation(&listener, path).await?;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml; charset=utf-8\r\nCache-Control: {cache}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            source.len()
        );
        socket.write_all(response.as_bytes()).await?;
        socket.write_all(&source).await?;
        socket.shutdown().await?;
        tokio::time::timeout(
            Duration::from_secs(5),
            tab.state.wait_for(|state| {
                state.error.is_some()
                    || state
                        .navigation
                        .as_ref()
                        .is_some_and(|nav| nav.url.as_str() == url)
            }),
        )
        .await??;
        wait_for_address_bar_completion(tab).await?;
        Ok::<_, anyhow::Error>((url, String::from_utf8_lossy(&source).into_owned()))
    };

    let (url, cached) = load(&mut tab, "/cached.svg", "max-age=3600").await?;
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    client.call("Page.enable", json!({})).await?;
    let params = json!({"frameId":target,"url":url});
    let result = client
        .call("Page.getResourceContent", params.clone())
        .await?;
    assert_eq!(result["base64Encoded"], false);
    assert_eq!(result["content"], cached);
    assert_eq!(
        client.eval("document.documentElement.localName").await?,
        expected_root
    );
    client.call("Network.clearBrowserCache", json!({})).await?;
    let error = client
        .call("Page.getResourceContent", params)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Reload the page in DevTools"),
        "{error}"
    );

    client.call("Runtime.enable", json!({})).await?;
    let (url, inspected) = load(&mut tab, "/inspected.svg", "no-store").await?;
    let params = json!({"frameId":target,"url":url});
    let result = client.call("Page.getResourceContent", params).await?;
    assert_eq!(result["base64Encoded"], false);
    assert_eq!(result["content"], inspected);
    assert_eq!(
        client.eval("document.documentElement.localName").await?,
        expected_root
    );
    let matches = client
        .call(
            "Page.searchInResource",
            json!({"frameId":target,"url":url,"query":"Original"}),
        )
        .await?;
    assert_eq!(
        matches["result"],
        json!([{"lineNumber":1,"lineContent":"<!-- Original 文档 /inspected.svg -->"}])
    );
    Ok(())
}

#[tokio::test]
async fn sources_on_cache_miss_waits_for_explicit_reload_and_records_inspected_navigations()
-> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/article", listener.local_addr()?);
    let serve = async |title: &str| {
        let mut socket = accept_navigation(&listener, "/article").await?;
        let html = format!("<title>{title}</title>");
        let response = format!(
            "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        socket.write_all(response.as_bytes()).await?;
        socket.shutdown().await?;
        Ok::<_, anyhow::Error>(html)
    };
    navigate(&tab, &url)?;
    serve("Private").await?;
    wait_for_navigation(&tab, &url, "Private").await?;
    wait_for_address_bar_completion(&mut tab).await?;

    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    client.call("Page.enable", json!({})).await?;
    client.call("Runtime.enable", json!({})).await?;
    let params = json!({"frameId":target,"url":url});
    for method in ["Page.getResourceContent", "Page.searchInResource"] {
        let mut request = params.clone();
        if method == "Page.searchInResource" {
            request["query"] = json!("Private");
        }
        let error = client.call(method, request).await.unwrap_err();
        assert!(
            error.to_string().contains("Reload the page in DevTools"),
            "{error}"
        );
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );

    let (_, reloaded) = tokio::try_join!(client.call("Page.reload", json!({})), serve("Reloaded"))?;
    wait_for_navigation(&tab, &url, "Reloaded").await?;
    wait_for_address_bar_completion(&mut tab).await?;
    let result = client.source_while_paused(params.clone()).await?;
    assert_eq!(result["content"], reloaded);

    // A native navigation with DevTools already inspecting the tab also
    // captures an uncached response, independently of the reload path.
    navigate(&tab, &url)?;
    let inspected = serve("Inspected").await?;
    wait_for_navigation(&tab, &url, "Inspected").await?;
    wait_for_address_bar_completion(&mut tab).await?;
    let result = client
        .call("Page.getResourceContent", params.clone())
        .await?;
    assert_eq!(result["content"], inspected);

    // Closing one inspector must not drop another inspector's response.
    let mut other =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    other.call("Runtime.enable", json!({})).await?;
    client.call("Runtime.disable", json!({})).await?;
    let result = client
        .call("Page.getResourceContent", params.clone())
        .await?;
    assert_eq!(result["content"], inspected);
    other.call("Runtime.disable", json!({})).await?;
    let error = client
        .call("Page.getResourceContent", params)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Reload the page in DevTools"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn window_color_scheme_reaches_stylo_and_scripts_before_load_and_on_change() -> Result<()> {
    use gpui::WindowAppearance;

    let profile = tempfile::tempdir()?;
    let (host, mut events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        Some(60),
        None,
        Some(0),
        Default::default(),
    )?;
    host.set_window_appearance(WindowAppearance::Dark);
    let (port, ws) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    let url = r#"data:text/html,<!doctype html><title>Scheme</title>
        <style>
          html { background: red }
          @media (prefers-color-scheme: dark) { html { background: blue } }
        </style>
        <body><script>
          const query = '(prefers-color-scheme: dark)';
          const dark = matchMedia(query);
          const frame = document.body.appendChild(document.createElement('iframe'));
          frame.hidden = true;
          window.initial = [dark.matches, frame.contentWindow.matchMedia(query).matches,
              getComputedStyle(document.documentElement).backgroundColor];
          window.changes = [];
          dark.onchange = event => changes.push(event.matches);
        </script>"#;
    navigate(&tab, url)?;
    let blue = [255, 0, 0, 255];
    let red = [0, 0, 255, 255];
    show_tab(&mut tab, "Scheme", 1, blue).await?;
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    let dark = json!([true, true, "rgb(0, 0, 255)"]);
    assert_eq!(client.eval("window.initial").await?, dark);

    host.set_window_appearance(WindowAppearance::VibrantLight);
    wait_for_color(&tab, red).await?;
    host.set_window_appearance(WindowAppearance::VibrantDark);
    wait_for_color(&tab, blue)
        .await
        .context("switch back to dark")?;
    assert_eq!(client.eval("window.changes").await?, json!([false, true]));
    client.reload_displayed_tab(&tab).await?;
    assert_eq!(client.eval("window.initial").await?, dark);

    // Explicit emulation takes precedence. Removing just the scheme restores
    // the window preference while retaining unrelated media features.
    client
        .call(
            "Emulation.setEmulatedMedia",
            json!({
                "features": [{"name": "prefers-color-scheme", "value": "light"}]
            }),
        )
        .await?;
    wait_for_color(&tab, red).await?;
    client.reload_displayed_tab(&tab).await?;
    assert_eq!(
        client.eval("window.initial").await?,
        json!([false, false, "rgb(255, 0, 0)"])
    );
    // CDP can open a tab in a separate browser context in the same window.
    tab.commands
        .send(TabCommand::Activity(DocumentActivity::new(false, false)))
        .map_err(|_| anyhow::anyhow!("hide tab"))?;
    let mut browser = Client::connect(&ws).await?;
    let context = browser
        .call("Target.createBrowserContext", json!({}))
        .await?;
    let second = browser
        .call(
            "Target.createTarget",
            json!({"url":url, "browserContextId":context["browserContextId"]}),
        )
        .await?;
    let id = second["targetId"].as_str().context("missing target")?;
    let mut other = attach_created_target(&host, &mut events, id).await?;
    show_tab(&mut other, "Scheme", 1, blue).await?;
    let mut second_client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{id}")).await?;
    assert_eq!(second_client.eval("window.initial").await?, dark);
    host.set_window_appearance(WindowAppearance::Light);
    wait_for_color(&other, red).await?;
    host.set_window_appearance(WindowAppearance::Dark);
    wait_for_color(&other, blue)
        .await
        .context("switch second tab to dark")?;
    show_tab(&mut tab, "Scheme", 2, red).await?;
    assert_eq!(
        client.eval("[dark.matches, window.changes]").await?,
        json!([false, []])
    );

    client
        .call(
            "Emulation.setEmulatedMedia",
            json!({
                "features": [{"name": "prefers-reduced-motion", "value": "reduce"}]
            }),
        )
        .await?;
    wait_for_color(&tab, blue)
        .await
        .context("clear emulated color scheme")?;
    host.set_window_appearance(WindowAppearance::Light);
    wait_for_color(&tab, red).await?;
    assert_eq!(
        client
            .eval("matchMedia('(prefers-reduced-motion: reduce)').matches")
            .await?,
        json!(true)
    );
    Ok(())
}

#[tokio::test]
async fn negotiated_color_scheme_follows_window_and_emulation_on_reload() -> Result<()> {
    use axum::{Router, http::HeaderMap, response::Html, routing::get};
    use gpui::WindowAppearance;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let (icons, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new()
        .route(
            "/",
            get(async |headers: HeaderMap| {
                let scheme = headers
                    .get("sec-ch-prefers-color-scheme")
                    .map_or("unset", |value| value.to_str().unwrap());
                (
                    [
                        ("Accept-CH", "Sec-CH-Prefers-Color-Scheme"),
                        ("Cache-Control", "no-store"),
                    ],
                    Html(format!(
                        "<title>{scheme}</title><style>html {{ background: blue }}
                         @media (prefers-color-scheme: light) {{ html {{ background: red }} }}</style>"
                    )),
                )
            }),
        )
        .route(
            "/favicon.ico",
            get(move |headers: HeaderMap| {
                let _ = icons.send(headers);
                async { axum::http::StatusCode::NO_CONTENT }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    host.set_window_appearance(WindowAppearance::Dark);
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(&tab, &url)?;
    show_tab(&mut tab, "unset", 1, [255, 0, 0, 255]).await?;
    // The opt-in already applies to the browser's same-origin icon request.
    let icon = tokio::time::timeout(Duration::from_secs(5), requests.recv())
        .await?
        .context("missing icon request")?;
    assert_eq!(icon["sec-ch-prefers-color-scheme"], "dark");
    tab.commands.send(TabCommand::Navigate(None))?;
    wait_for_navigation(&tab, &url, "dark").await?;
    wait_for_address_bar_completion(&mut tab).await?;

    let id = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client = Client::connect(&format!("ws://127.0.0.1:{port}/devtools/page/{id}")).await?;
    for (features, expected) in [
        (
            json!([{"name":"prefers-color-scheme","value":"light"}]),
            "light",
        ),
        (json!([]), "dark"),
    ] {
        client
            .call("Emulation.setEmulatedMedia", json!({"features": features}))
            .await?;
        client.call("Page.reload", json!({})).await?;
        wait_for_navigation(&tab, &url, expected).await?;
    }
    host.set_window_appearance(WindowAppearance::Light);
    wait_for_color(&tab, [0, 0, 255, 255]).await?;
    client.call("Page.reload", json!({})).await?;
    wait_for_navigation(&tab, &url, "light").await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn native_touch_points_reach_the_first_script_and_survive_emulation() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_host(
        Some(profile.path().to_owned()),
        profile.path().join("Downloads"),
        None,
        None,
        Some(0),
        Default::default(),
        10,
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(
        &tab,
        r#"data:text/html,<title>Touch</title><style>html{background:red}</style>
        <body><script>
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        window.initialTouch = [navigator.maxTouchPoints, child.navigator.maxTouchPoints,
            'ontouchstart' in window, 'ontouchstart' in child.HTMLElement.prototype,
            document.createEvent('TouchEvent') instanceof TouchEvent];
        </script>"#,
    )?;
    show_tab(&mut tab, "Touch", 1, [0, 0, 255, 255]).await?;
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
    assert_eq!(
        client.eval("window.initialTouch").await?,
        json!([10, 10, true, true, true])
    );

    for (params, count) in [
        (json!({"enabled":true, "maxTouchPoints":3}), 3),
        (json!({"enabled":false}), 10),
    ] {
        client
            .call("Emulation.setTouchEmulationEnabled", params)
            .await?;
        assert_eq!(client.eval("navigator.maxTouchPoints").await?, json!(count));
        client.reload_displayed_tab(&tab).await?;
        assert_eq!(
            client.eval("window.initialTouch").await?,
            json!([count, count, true, true, true])
        );
    }
    Ok(())
}

#[tokio::test]
async fn devtools_reload_keeps_the_displayed_viewport_for_scripts_and_pointer_input() -> Result<()>
{
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(
        &tab,
        r#"data:text/html,<title>Chart</title>
        <style>html{background:red}body{margin:0}svg{display:block;width:50%;height:20px;margin-left:25%}</style>
        <svg></svg><script>
        window.initialSize = [innerWidth, innerHeight, devicePixelRatio];
        const chart = document.querySelector('svg');
        chart.onpointermove = event => {
            const rect = chart.getBoundingClientRect();
            window.fraction = (event.clientX - rect.left) / rect.width;
            document.documentElement.style.background = 'blue';
        };
        </script>"#,
    )?;
    show_tab(&mut tab, "Chart", 1, [0, 0, 255, 255]).await?;
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client =
        Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;

    let document = client.reload_displayed_tab(&tab).await?;
    assert_eq!(client.eval("window.initialSize").await?, json!([40, 30, 2]));
    tab.commands
        .send(TabCommand::pointer(RendererViewportPointerInput {
            document,
            viewport_revision: 1,
            event: "mousemove",
            position: (20., 10.),
            button: -1,
            buttons: 0,
            click_count: 0,
            modifiers: 0,
        }))?;
    wait_for_color(&tab, [255, 0, 0, 255]).await?;
    assert_eq!(client.eval("window.fraction").await?, json!(0.5));

    // Explicit device emulation takes precedence until the frontend clears it.
    client
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": 90, "height": 60, "deviceScaleFactor": 1, "mobile": false
            }),
        )
        .await?;
    client.reload_displayed_tab(&tab).await?;
    assert_eq!(client.eval("window.initialSize").await?, json!([90, 60, 1]));
    client
        .call("Emulation.clearDeviceMetricsOverride", json!({}))
        .await?;
    assert_eq!(
        client
            .eval("[innerWidth, innerHeight, devicePixelRatio]")
            .await?,
        json!([40, 30, 2])
    );
    Ok(())
}

#[tokio::test]
async fn page_frontend_inspects_the_displayed_document_and_releases_the_overlay() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    let url = "data:text/html,<title>Inspect</title><style>html{background:red}body{margin:0}div{width:24px;height:20px}</style><div id=probe></div><script>window.clicks=0;probe.onclick=()=>clicks++</script>";
    navigate(&tab, url)?;
    let document = show_tab(&mut tab, "Inspect", 1, [0, 0, 255, 255]).await?;
    let target = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{target}");
    let mut client = Client::connect(&url).await?;
    let frame = client.call("Page.getFrameTree", json!({})).await?;
    assert_eq!(frame["frameTree"]["frame"]["id"], target);
    assert!(
        !frame["frameTree"]["frame"]["loaderId"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert_eq!(client.eval("document.title").await?, "Inspect");
    for method in ["DOM.enable", "Overlay.enable"] {
        client.call(method, json!({})).await?;
    }
    let tree = client.call("DOM.getDocument", json!({})).await?;
    let selected = client
        .call(
            "DOM.querySelector",
            json!({"nodeId":tree["root"]["nodeId"],"selector":"#probe"}),
        )
        .await?;
    let node = &selected["nodeId"];
    client
        .call("DOM.setInspectedNode", json!({"nodeId":node}))
        .await?;
    let command = json!({
        "expression":"$0 === document.querySelector('#probe')",
        "includeCommandLineAPI":true
    });
    let selection = client.call("Runtime.evaluate", command).await?;
    assert_eq!(selection["result"]["value"], true, "{selection}");
    assert_eq!(client.eval("typeof $0").await?, "undefined");
    let details = client
        .call("DOM.describeNode", json!({"nodeId":node}))
        .await?;
    // The menu must inspect the original hit, even if opening the tools
    // resizes the page before the frontend attaches.
    let press = RendererViewportPointerInput {
        document,
        viewport_revision: 1,
        event: "mousedown",
        position: (12., 10.),
        button: 2,
        buttons: 2,
        click_count: 1,
        modifiers: 0,
    };
    let (reply, menu) = oneshot::channel();
    tab.commands.send(TabCommand::pointer(press))?;
    tab.commands.send(TabCommand::Pointer {
        sampled_at: Instant::now(),
        input: RendererViewportPointerInput {
            event: "mouseup",
            buttons: 0,
            ..press
        },
        context_menu: Some(reply),
    })?;
    let menu = tokio::time::timeout(Duration::from_secs(5), menu).await??;
    assert_eq!(
        json!(menu.target.backend_node_id),
        details["node"]["backendNodeId"]
    );
    let config = json!({"contentColor":{"r":0,"g":255,"b":0,"a":1}});
    let highlight = json!({"nodeId":node,"highlightConfig":config});
    client
        .call("Overlay.highlightNode", highlight.clone())
        .await?;
    wait_for_color(&tab, [0, 255, 0, 255]).await?;
    // Console history and overlay ownership belong to the selecting session.
    let mut other = Client::connect(&url).await?;
    let selection = other
        .call(
            "Runtime.evaluate",
            json!({
                "expression":"typeof $0", "includeCommandLineAPI":true
            }),
        )
        .await?;
    assert_eq!(selection["result"]["value"], "undefined", "{selection}");
    other.socket.close(None).await?;
    assert_eq!(client.eval("document.title").await?, "Inspect");
    client.call("Overlay.hideHighlight", json!({})).await?;
    wait_for_color(&tab, [0, 0, 255, 255]).await?;

    let inspect = json!({"mode":"searchForNode","highlightConfig":config});
    let hover = || {
        tab.commands
            .send(TabCommand::pointer(RendererViewportPointerInput {
                document,
                viewport_revision: 1,
                event: "mousemove",
                position: (12., 10.),
                button: -1,
                buttons: 0,
                click_count: 0,
                modifiers: 0,
            }))
            .map_err(|_| anyhow::anyhow!("move over page"))
    };
    client
        .call("Overlay.setInspectMode", inspect.clone())
        .await?;
    hover()?;
    wait_for_color(&tab, [0, 255, 0, 255]).await?;
    tab.commands
        .send(TabCommand::Key(KeyInput {
            event: "keydown",
            key: "Escape".into(),
            code: "Escape".into(),
            text: None,
            modifiers: 0,
            repeat: false,
        }))
        .map_err(|_| anyhow::anyhow!("cancel picker"))?;
    wait_for_color(&tab, [0, 0, 255, 255]).await?;
    client.call("Overlay.setInspectMode", inspect).await?;
    assert!(
        client
            .events
            .iter()
            .any(|e| e["method"] == "Overlay.inspectModeCanceled")
    );
    hover()?;
    wait_for_color(&tab, [0, 255, 0, 255]).await?;
    click(&tab, 0)?;
    wait_for_color(&tab, [0, 0, 255, 255]).await?;
    assert_eq!(client.eval("window.clicks").await?, 0);
    assert!(
        client
            .events
            .iter()
            .any(|e| e["method"] == "Overlay.inspectNodeRequested"
                && e["params"]["backendNodeId"] == details["node"]["backendNodeId"])
    );
    client.eval("probe.style.background='blue'").await?;
    wait_for_color(&tab, [255, 0, 0, 255]).await?;
    client.call("Overlay.highlightNode", highlight).await?;
    wait_for_color(&tab, [0, 255, 0, 255]).await?;
    client.socket.close(None).await?;
    wait_for_color(&tab, [255, 0, 0, 255]).await?;
    drop(tab);
    host.shutdown();
    assert!(!profile.path().join("DevToolsActivePort").exists());
    Ok(())
}

#[tokio::test]
async fn devtools_evaluation_can_navigate_while_another_target_keeps_running() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let source = host.open_tab()?;
    let other = host.open_tab()?;
    let mut clients = Vec::new();
    for (tab, title) in [(&source, "Source"), (&other, "Other")] {
        let url = format!("data:text/html,<title>{title}</title>");
        navigate(tab, &url)?;
        wait_for_navigation(tab, &url, title).await?;
        let target = tab
            .state
            .borrow()
            .target_id
            .clone()
            .context("missing target")?;
        let mut client =
            Client::connect(format!("ws://127.0.0.1:{port}/devtools/page/{target}")).await?;
        client.call("Runtime.enable", json!({})).await?;
        clients.push(client);
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/from-cdp", listener.local_addr()?);
    let expression = format!("location.assign('{url}'); 42");
    // Runtime.evaluate acknowledges the script separately from navigation.
    let (value, socket) = tokio::try_join!(
        clients[0].eval(&expression),
        accept_navigation(&listener, "/from-cdp")
    )?;
    assert_eq!(value, 42);
    assert_eq!(clients[1].eval("document.title").await?, "Other");
    finish_navigation(socket, &source, &url).await?;
    assert_eq!(clients[0].eval("document.title").await?, "Loaded");
    Ok(())
}

#[tokio::test]
async fn service_worker_can_serve_native_reload_and_first_navigation_after_restart() -> Result<()> {
    use axum::{Router, response::Html, routing::get};

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let app = Router::new()
        .route("/", get(async || Html(r#"<script>
            history.replaceState({}, '', location.href);
            navigator.serviceWorker.register('/sw.js')
                .then(() => navigator.serviceWorker.ready)
                .then(() => document.title = 'Ready');
        </script>"#)))
        .route("/sw.js", get(async || (
            [("Content-Type", "text/javascript")],
            r#"self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));
            self.addEventListener('fetch', event => {
                if (event.request.mode === 'navigate') {
                    event.respondWith(new Response('<title>Controlled</title>',
                        {headers: {'Content-Type': 'text/html'}}));
                }
            });"#,
        )));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(&tab, &url)?;
    let before = wait_for_navigation(&tab, &url, "Ready").await?;
    let id = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client = Client::connect(&format!("ws://127.0.0.1:{port}/devtools/page/{id}")).await?;
    let history = client.call("Page.getNavigationHistory", json!({})).await?;
    let entries = history["entries"].as_array().context("history entries")?;
    assert_eq!(entries.len(), client.eval("history.length").await?);
    assert_eq!(entries.last().unwrap()["url"], url);

    tab.commands.send(TabCommand::Navigate(None))?;
    let after = wait_for_navigation(&tab, &url, "Controlled").await?;
    assert_ne!(before, after);
    tokio::time::timeout(
        Duration::from_secs(5),
        tab.state.wait_for(|state| !state.loading),
    )
    .await??;
    assert_eq!(client.eval("document.title").await?, "Controlled");
    let reloaded = client.call("Page.getNavigationHistory", json!({})).await?;
    assert_eq!(reloaded["currentIndex"], history["currentIndex"]);
    assert_eq!(reloaded["entries"].as_array().unwrap().len(), entries.len());
    client.socket.close(None).await?;
    drop(tab);
    host.shutdown();

    let (reopened, _events) = BrowserHost::start(Some(profile.path().to_owned()), None, None)?;
    let tab = reopened.open_tab()?;
    navigate(&tab, &url)?;
    wait_for_navigation(&tab, &url, "Controlled").await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn native_navigation_preserves_the_page_session_and_rebinds_its_inspector() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, _events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, _) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(
        &tab,
        "data:text/html,<title>Before</title><style>body{background:red}</style>",
    )?;
    show_tab(&mut tab, "Before", 1, [0, 0, 255, 255]).await?;
    let id = tab
        .state
        .borrow()
        .target_id
        .clone()
        .context("missing target")?;
    let mut client = Client::connect(&format!("ws://127.0.0.1:{port}/devtools/page/{id}")).await?;
    for method in ["Page.enable", "DOM.enable", "Overlay.enable"] {
        client.call(method, json!({})).await?;
    }
    let before = client.call("Page.getFrameTree", json!({})).await?;
    client.call("DOM.getDocument", json!({})).await?;

    navigate(
        &tab,
        "data:text/html,<title>After</title><style>body{margin:0;background:blue;height:100vh}</style><body>",
    )?;
    show_tab(&mut tab, "After", 2, [255, 0, 0, 255]).await?;
    let after = client.call("Page.getFrameTree", json!({})).await?;
    let frame = &after["frameTree"]["frame"];
    assert_eq!(frame["id"], id);
    assert_ne!(frame["loaderId"], before["frameTree"]["frame"]["loaderId"]);
    assert_eq!(client.eval("document.title").await?, "After");
    let history = client.call("Page.getNavigationHistory", json!({})).await?;
    let index = history["currentIndex"].as_u64().context("history index")? as usize;
    assert_eq!(history["entries"][index - 1]["title"], "Before");
    assert_eq!(history["entries"][index]["title"], "After");
    assert!(
        client
            .events
            .iter()
            .any(|e| e["method"] == "Page.frameNavigated"
                && e["params"]["frame"]["loaderId"] == frame["loaderId"])
    );
    let tree = client.call("DOM.getDocument", json!({})).await?;
    let body = client
        .call(
            "DOM.querySelector",
            json!({"nodeId":tree["root"]["nodeId"],"selector":"body"}),
        )
        .await?;
    client
        .call(
            "Overlay.highlightNode",
            json!({
                "nodeId":body["nodeId"],
                "highlightConfig":{"contentColor":{"r":0,"g":255,"b":0,"a":1}}
            }),
        )
        .await?;
    wait_for_color(&tab, [0, 255, 0, 255]).await?;
    client.socket.close(None).await?;
    wait_for_color(&tab, [255, 0, 0, 255]).await?;
    Ok(())
}

#[tokio::test]
async fn browser_discovery_and_target_control_share_the_native_tab_list() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let (host, mut events) = BrowserHost::start_with_debugging(
        Some(profile.path().to_owned()),
        None,
        None,
        Some(0),
        Default::default(),
    )?;
    let (port, ws) = endpoint(&profile)?;
    let mut tab = host.open_tab()?;
    navigate(
        &tab,
        "data:text/html,<title>Local</title><style>html{background:red}</style>",
    )?;
    show_tab(&mut tab, "Local", 1, [0, 0, 255, 255]).await?;
    let mut http = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    http.write_all(
        format!("GET /json/list HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await?;
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), http.read_to_string(&mut response)).await??;
    let targets: Vec<Value> = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1)?;
    assert_eq!(targets.len(), 1);
    let id = tab.state.borrow().target_id.clone().unwrap();
    assert_eq!(targets[0]["id"], id);
    assert_eq!(targets[0]["title"], "Local");
    // Resolve the link as a browser on the discovery origin would. Fetch the
    // entry point and send its actual origin with the page WebSocket upgrade.
    let frontend = url::Url::parse(&format!("http://localhost:{port}/json/list"))?
        .join(targets[0]["devtoolsFrontendUrl"].as_str().unwrap())?;
    assert_eq!(frontend.path(), "/devtools/frontend/devtools_app.html");
    let mut http = tokio::net::TcpStream::connect((frontend.host_str().unwrap(), port)).await?;
    http.write_all(
        format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            &frontend[url::Position::BeforePath..],
            &frontend[url::Position::BeforeHost..url::Position::BeforePath],
        )
        .as_bytes(),
    )
    .await?;
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), http.read_to_end(&mut response)).await??;
    assert!(response.starts_with(b"HTTP/1.1 200 OK"));
    let page = frontend
        .query()
        .and_then(|query| query.strip_prefix("ws="))
        .unwrap();
    assert_eq!(page, format!("127.0.0.1:{port}/devtools/page/{id}"));
    let mut request = format!("ws://{page}").into_client_request()?;
    request
        .headers_mut()
        .insert("Origin", frontend.origin().ascii_serialization().parse()?);
    let mut inspector = Client::connect(request).await?;
    assert_eq!(inspector.eval("document.title").await?, "Local");
    inspector.socket.close(None).await?;
    let mut browser = Client::connect(&ws).await?;
    let url = "data:text/html,<title>Remote</title>";
    let remote = browser
        .call("Target.createTarget", json!({"url":url}))
        .await?;
    let remote = remote["targetId"].as_str().context("new target")?;
    let second = attach_created_target(&host, &mut events, remote).await?;
    wait_for_navigation(&second, url, "Remote").await?;
    browser
        .call("Target.activateTarget", json!({"targetId":id}))
        .await?;
    browser
        .call("Target.closeTarget", json!({"targetId":remote}))
        .await?;
    let mut activated = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = events.recv().await {
            match event {
                BrowserEvent::ActivateTarget(target) if target == id => activated = true,
                BrowserEvent::CloseTarget(target) if target == remote => return,
                _ => {}
            }
        }
        panic!("missing target closure");
    })
    .await?;
    assert!(activated);
    // Hold on to the UI handle. The viewport task must still stop when the
    // protocol owner drops the target, without waiting for another UI event.
    tokio::time::timeout(Duration::from_secs(5), second.commands.closed()).await?;
    let remaining = browser.call("Target.getTargets", json!({})).await?;
    assert_eq!(remaining["targetInfos"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["targetInfos"][0]["targetId"], id);
    Ok(())
}
