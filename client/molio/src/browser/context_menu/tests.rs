use std::rc::Rc;

use anyhow::Result;
use gpui::{MouseButton, TestAppContext, VisualTestContext, WindowHandle, point, size};

use super::*;
use crate::{
    browser::tests::{html_url, wait_for_browser},
    host::BrowserHost,
};

fn page(html: &str) -> Result<(WindowHandle<BrowserWindow>, VisualTestContext)> {
    open_url(html_url(html), None)
}

fn open_url(
    url: String,
    directory: Option<&std::path::Path>,
) -> Result<(WindowHandle<BrowserWindow>, VisualTestContext)> {
    let (host, events) = match directory {
        Some(dir) => {
            BrowserHost::start_with_download_directory(None, dir.to_owned(), Some(60), None)?
        }
        None => BrowserHost::start(None, Some(60), None)?,
    };
    let mut app = TestAppContext::single();
    app.update(crate::browser::bind_keys);
    let browser = app.open_window(size(px(720.), px(520.)), |window, cx| {
        BrowserWindow::new(
            Rc::new(host),
            events,
            Some(url),
            Default::default(),
            window,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(browser.into(), &app);
    cx.update(|window, _| window.activate());
    cx.run_until_parked();
    assert!(cx.update(|window, _| window.is_window_active()));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    wait_for_browser(&browser, &mut cx, "no viewport frame", |browser| {
        let tab = browser.current().unwrap();
        tab.title() == "Ready"
            && tab
                .connection
                .as_ref()
                .unwrap()
                .viewport
                .read(|frame| Some(frame.document) == tab.state.document && frame.pixels.is_some())
                == Some(true)
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    Ok((browser, cx))
}

fn right_click(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, None, Default::default());
    cx.simulate_mouse_down(position, MouseButton::Right, Default::default());
    cx.simulate_mouse_up(position, MouseButton::Right, Default::default());
}

fn open_menu(
    browser: &WindowHandle<BrowserWindow>,
    cx: &mut VisualTestContext,
    position: Point<Pixels>,
) -> Result<()> {
    right_click(cx, position);
    wait_for_browser(browser, cx, "no context menu", |view| {
        matches!(view.popup, Some(Popup::Context(_)))
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    Ok(())
}

#[test]
fn page_context_menu_obeys_cancellation_and_uses_the_linked_image_target() -> Result<()> {
    let (browser, mut cx) = page(
        r#"
        <title>Ready</title><base href="https://example.test/dir/">
        <body style="margin:0" oncontextmenu="document.title='event '+(++window.count)">
        <script>window.count=0</script>
        <div style="height:60px" oncontextmenu="event.preventDefault()">custom menu</div>
        <a href="../article"><img width="130" height="80" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw=="></a>
    "#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    right_click(&mut cx, origin + point(px(32.), px(24.)));
    wait_for_browser(
        &browser,
        &mut cx,
        "page did not receive contextmenu",
        |view| view.current().unwrap().title() == "event 1",
    )?;
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    open_menu(&browser, &mut cx, origin + point(px(32.), px(90.)))?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        let labels: Vec<_> = menu.items.iter().map(|item| item.label.as_ref()).collect();
        assert_eq!(
            labels,
            [
                "Open link in new tab",
                "Copy link address",
                "Save link",
                "Open image in new tab",
                "Copy image address",
                "Inspect"
            ]
        );
    })?;
    let copy = cx.debug_bounds("context-item-1").unwrap().center();
    cx.simulate_click(copy, Default::default());
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("https://example.test/article")
    );
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    wait_for_browser(&browser, &mut cx, "unexpected event count", |view| {
        view.current().unwrap().title() == "event 2"
    })?;
    Ok(())
}

#[test]
fn image_menu_uses_the_loaded_srcset_url_in_a_gbk_document() -> Result<()> {
    use axum::{Router, http::Uri, routing::get};

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let origin = format!("http://{}", listener.local_addr()?);
    let (sent, received) = std::sync::mpsc::channel();
    let app = Router::new()
        .route(
            "/",
            get(async || {
                (
                    [("Content-Type", "text/html; charset=gbk")],
                    r#"<img width="160" height="80" srcset="/p?q=&#x4e2d; 1x"
                onload="document.title='Ready'"
                oncontextmenu="document.title=document.characterSet+'|'+this.currentSrc">"#,
                )
            }),
        )
        .route(
            "/p",
            get(async move |uri: Uri| {
                let _ = sent.send(uri.to_string());
                (
                    [("Content-Type", "image/svg+xml")],
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="80"/>"#,
                )
            }),
        );
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let (browser, mut cx) = open_url(origin.clone(), None)?;
    let loaded = format!("{origin}{}", received.try_recv()?);
    assert_eq!(loaded, format!("{origin}/p?q=%E4%B8%AD"));
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(30.), px(20.));
    open_menu(&browser, &mut cx, position)?;
    wait_for_browser(&browser, &mut cx, "currentSrc was not reported", |view| {
        view.current().unwrap().title() != "Ready"
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), format!("GBK|{loaded}"));
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert!(menu.items.iter().any(
            |item| matches!(&item.command, Some(Command::CopyAddress(url)) if url == &loaded)
        ));
        assert!(menu.items.iter().any(|item|
            matches!(&item.command, Some(Command::Download(download)) if download.url == loaded)
        ));
    })?;
    server.abort();
    Ok(())
}

fn save_image_at(
    browser: &WindowHandle<BrowserWindow>,
    cx: &mut VisualTestContext,
    y: f32,
    path: &std::path::Path,
) -> Result<Vec<u8>> {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(40.), px(y));
    open_menu(browser, cx, position)?;
    let save = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(save, Default::default());
    wait_for_browser(browser, cx, "image download did not finish", |_| {
        path.exists()
    })?;
    Ok(std::fs::read(path)?)
}

#[test]
fn save_image_writes_the_displayed_response_without_refetching() -> Result<()> {
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        response::Html,
        routing::get,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let origin = format!("http://{}", listener.local_addr()?);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(32, 24, image::Rgb([17, 81, 148]))
        .write_to(&mut png, image::ImageFormat::Png)?;
    let expected = png.into_inner();
    let (sent, received) = std::sync::mpsc::channel();
    let mut app = Router::new().route(
        "/",
        get(async || {
            Html(
                r#"
        <body style="margin:0" onload="document.title='Ready'">
        <style>img{display:block;width:120px;height:60px}</style>
        <img src="/photo.png" referrerpolicy="no-referrer">
        <img crossorigin="anonymous" src="/cors.png">
        <img src="/cached.png">
        <img src="/invalid.png">
    "#,
            )
        }),
    );
    app = app.route("/invalid.png", get(async || Html("<title>Preview</title>")));
    for name in ["photo.png", "cors.png", "cached.png"] {
        let sent = sent.clone();
        let bytes = expected.clone();
        app = app.route(
            &format!("/{name}"),
            get(move |headers: HeaderMap| {
                let image = headers
                    .get("sec-fetch-dest")
                    .is_some_and(|dest| dest == "image");
                let _ = sent.send((name, headers));
                let cache = if name == "cached.png" {
                    "max-age=3600"
                } else {
                    "no-store"
                };
                let (mime, body) = if image {
                    ("image/png", bytes.clone())
                } else {
                    ("text/html", b"<title>Preview</title>".to_vec())
                };
                let status = if name == "photo.png" {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                };
                async move {
                    (
                        status,
                        [("Content-Type", mime), ("Cache-Control", cache)],
                        body,
                    )
                }
            }),
        );
    }
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let directory = tempfile::tempdir()?;
    let (browser, mut cx) = open_url(origin, Some(directory.path()))?;
    for (name, y) in [("photo.png", 30.), ("cors.png", 90.), ("cached.png", 150.)] {
        let saved = save_image_at(&browser, &mut cx, y, &directory.path().join(name))?;
        assert_eq!(saved, expected, "{name}");
    }
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(40.), px(210.));
    open_menu(&browser, &mut cx, position)?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else { panic!() };
        assert!(menu.items.iter().any(|item|
            matches!(&item.command, Some(Command::CopyAddress(url)) if url.ends_with("/invalid.png"))
        ));
        assert!(!menu.items.iter().any(|item| matches!(item.command, Some(Command::Download(_)))));
    })?;
    let requests: Vec<_> = received.try_iter().collect();
    for (name, mode) in [
        ("photo.png", "no-cors"),
        ("cors.png", "cors"),
        ("cached.png", "no-cors"),
    ] {
        let hits: Vec<_> = requests.iter().filter(|(path, _)| *path == name).collect();
        assert_eq!(hits.len(), 1, "{name}");
        for (_, headers) in hits {
            assert_eq!(headers["sec-fetch-dest"], "image");
            assert_eq!(headers["sec-fetch-mode"], mode);
            assert!(headers["accept"].to_str()?.contains("image/"));
        }
    }
    server.abort();
    Ok(())
}

#[test]
fn save_image_keeps_the_service_worker_response_instead_of_server_html() -> Result<()> {
    use axum::{Router, response::Html, routing::get};

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let origin = format!("http://{}", listener.local_addr()?);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([27, 38, 49]))
        .write_to(&mut png, image::ImageFormat::Png)?;
    let expected = png.into_inner();
    let worker = format!(
        r#"
        self.addEventListener('activate', e => e.waitUntil(self.clients.claim()));
        self.addEventListener('fetch', e => {{
            if (new URL(e.request.url).pathname === '/worker.png') {{
                e.respondWith(new Response(new Uint8Array({expected:?}), {{
                    headers: {{'Content-Type':'image/png', 'Cache-Control':'no-store'}}
                }}));
            }}
        }});
    "#
    );
    let (sent, received) = std::sync::mpsc::channel();
    let app = Router::new()
        .route(
            "/",
            get(async || {
                Html(
                    r#"
            <img id="photo" width="100" height="80" onload="document.title='Ready'">
            <script>
            (async () => {
                const controlled = navigator.serviceWorker.controller ? Promise.resolve() :
                    new Promise(resolve => navigator.serviceWorker.addEventListener(
                        'controllerchange', resolve, {once:true}));
                await navigator.serviceWorker.register('/sw.js');
                await navigator.serviceWorker.ready;
                await controlled;
                photo.src = '/worker.png';
            })();
            </script>
        "#,
                )
            }),
        )
        .route(
            "/sw.js",
            get(async move || ([("content-type", "text/javascript")], worker)),
        )
        .route(
            "/worker.png",
            get(async move || {
                let _ = sent.send(());
                Html("<title>Preview</title>")
            }),
        );
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let directory = tempfile::tempdir()?;
    let (browser, mut cx) = open_url(origin, Some(directory.path()))?;
    let saved = save_image_at(&browser, &mut cx, 30., &directory.path().join("worker.png"))?;
    assert_eq!(saved, expected);
    assert!(received.try_recv().is_err(), "unexpected network fallback");
    server.abort();
    Ok(())
}

#[test]
fn page_menu_fits_at_the_edge_and_skips_disabled_commands() -> Result<()> {
    let (browser, mut cx) = page(
        "<title>Ready</title><body style='height:100vh' onclick='document.title=\"clicked\"'>",
    )?;
    let edge = point(px(717.), px(517.));
    open_menu(&browser, &mut cx, edge)?;
    let bounds = cx.debug_bounds("context-menu").unwrap();
    assert!(bounds.right() <= px(720.) && bounds.bottom() <= px(520.));
    cx.simulate_keystrokes("down down");
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert!(menu.items[1].command.is_none());
        assert_eq!(menu.items[menu.selected.unwrap()].label.as_ref(), "Reload");
    })?;
    cx.simulate_keystrokes("escape");
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, edge)?;
    cx.simulate_click(point(px(100.), px(300.)), Default::default());
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, edge)?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Ready")
    })?;
    Ok(())
}

#[test]
fn menu_forwards_releases_for_keys_pressed_on_the_page() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <script>
        const events = [];
        onkeydown = e => {
            if (e.key === 'b') document.title = 'Events ' + events.join(' ');
            else events.push('down-' + e.key);
        };
        onkeyup = e => events.push('up-' + e.key);
        </script>"#,
    )?;
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(34.), px(32.));
    cx.simulate_click(position, Default::default());
    cx.simulate_keystrokes("w a");
    open_menu(&browser, &mut cx, position)?;
    // An auto-repeat while the menu is open must not transfer ownership of A.
    cx.simulate_event(gpui::KeyDownEvent {
        physical_key: None,
        keystroke: gpui::Keystroke::parse("a").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    cx.simulate_keystrokes("y");
    for key in ["w", "a", "y"] {
        cx.simulate_event(gpui::KeyUpEvent {
            physical_key: None,
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
    }
    cx.simulate_keystrokes("escape b");
    wait_for_browser(
        &browser,
        &mut cx,
        "page did not report key events",
        |view| view.current().unwrap().title().starts_with("Events "),
    )?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(
            view.current().unwrap().title(),
            "Events down-w down-a up-w up-a"
        );
    })?;
    Ok(())
}

#[test]
fn menu_key_release_uses_the_physical_key_after_shift_changes() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title><body style="height:300px">
        <script>
        const releases = [];
        onkeyup = e => releases.push(e.key);
        onkeydown = e => { if (e.key === 'b') document.title = 'Releases ' + releases.join(',') };
        </script>"#,
    )?;
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(34.), px(32.));
    open_menu(&browser, &mut cx, position)?;
    let press = |key| gpui::KeyDownEvent {
        physical_key: Some(18),
        keystroke: gpui::Keystroke::parse(key).unwrap(),
        is_held: false,
        prefer_character_input: false,
    };
    let release = gpui::KeyUpEvent {
        physical_key: Some(18),
        keystroke: gpui::Keystroke::parse("1").unwrap(),
    };
    // GPUI reports shifted punctuation as the character itself on macOS.
    cx.simulate_event(press("!"));
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_event(release.clone());
    cx.simulate_event(press("1"));
    cx.simulate_event(release);
    cx.simulate_keystrokes("b");
    wait_for_browser(&browser, &mut cx, "no key report", |view| {
        view.current().unwrap().title().starts_with("Releases ")
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Releases 1");
    })?;
    Ok(())
}

#[test]
fn menu_key_releases_do_not_reach_the_focused_page_button() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <button style="width:160px;height:80px" oncontextmenu="this.focus()" onclick="++clicks">Submit</button>
        <script>
        let clicks = 0, releases = 0;
        onkeyup = e => { if (e.key === ' ' || e.key === 'Escape') ++releases };
        onkeydown = e => { if (e.key === 'b') document.title = clicks + '/' + releases };
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(34.), px(32.)))?;
    cx.simulate_keystrokes("up up up up space");
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let release = gpui::KeyUpEvent {
        physical_key: None,
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    };
    cx.simulate_event(release.clone());
    open_menu(&browser, &mut cx, origin + point(px(34.), px(32.)))?;
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_event(gpui::KeyUpEvent {
        physical_key: None,
        keystroke: gpui::Keystroke::parse("escape").unwrap(),
    });
    cx.simulate_keystrokes("b");
    wait_for_browser(
        &browser,
        &mut cx,
        "page did not receive the next key",
        |view| view.current().unwrap().title() != "Ready",
    )?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "0/0")
    })?;
    cx.simulate_keystrokes("space");
    cx.simulate_event(release);
    cx.simulate_keystrokes("b");
    wait_for_browser(&browser, &mut cx, "normal space release was lost", |view| {
        view.current().unwrap().title() == "1/1"
    })?;
    Ok(())
}

#[test]
fn failed_navigation_retires_the_page_menu_and_blocks_the_old_surface() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("missing.html");
    let url = url::Url::from_file_path(&missing).unwrap();
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <script>
        let count = 0;
        oncontextmenu = () => ++count;
        onkeydown = () => document.title = 'Count ' + count;
        </script>"#,
    )?;
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(32.), px(32.));
    open_menu(&browser, &mut cx, position)?;
    browser.update(&mut cx, |view, _, _| {
        view.send(TabCommand::Navigate(Some(url.to_string())))
    })?;
    wait_for_browser(&browser, &mut cx, "expected a failed navigation", |view| {
        view.current().unwrap().state.error.is_some()
    })?;
    browser.update(&mut cx, |view, _, _| assert!(view.popup.is_none()))?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    right_click(&mut cx, position);
    // Send a barrier through the same command queue as the pointer events.
    browser.update(&mut cx, |view, _, _| {
        view.send(TabCommand::Key(crate::host::KeyInput {
            event: "keydown",
            key: "F2".into(),
            code: "F2".into(),
            text: None,
            modifiers: 0,
            repeat: false,
        }));
    })?;
    wait_for_browser(&browser, &mut cx, "original page did not respond", |view| {
        view.current().unwrap().title().starts_with("Count ")
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Count 1");
        assert!(view.popup.is_none());
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tab = cx.debug_bounds("tab-1").unwrap().center();
    open_menu(&browser, &mut cx, tab)?;
    browser.update(&mut cx, |view, _, _| {
        let tab = view.current().unwrap();
        assert_eq!(tab.address_url(), url.as_str());
        assert_ne!(tab.url(), tab.address_url());
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        let duplicate = menu
            .items
            .iter()
            .find(|item| item.label.as_ref() == "Duplicate")
            .unwrap();
        assert!(duplicate.command.is_none());
    })?;
    Ok(())
}

#[test]
fn a_late_page_menu_cannot_replace_the_tab_menu() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <script>
        oncontextmenu = () => {
            const end = performance.now() + 150;
            while (performance.now() < end) {}
            setTimeout(() => document.title = 'Handled', 50);
        };
        </script>"#,
    )?;
    let surface = cx.debug_bounds("moli-surface").unwrap().center();
    let tab = cx.debug_bounds("tab-1").unwrap().center();
    right_click(&mut cx, surface);
    open_menu(&browser, &mut cx, tab)?;
    wait_for_browser(
        &browser,
        &mut cx,
        "page did not handle contextmenu",
        |view| view.current().unwrap().title() == "Handled",
    )?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert_eq!(menu.items[0].label.as_ref(), "New tab");
    })?;
    Ok(())
}

#[test]
fn editor_menu_preserves_focus_for_paste_and_protects_passwords() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title><style>body{margin:0}input{display:block;width:220px;height:60px}</style>
        <input oninput="document.title=this.value">
        <input type="password" value="sensitive" onfocus="this.select()">"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
    open_menu(&browser, &mut cx, origin + point(px(25.), px(25.)))?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(
        &browser,
        &mut cx,
        "paste did not reach the focused control",
        |view| view.current().unwrap().title() == "pasted",
    )?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, origin + point(px(25.), px(25.)))?;
    let select_all = cx.debug_bounds("context-item-3").unwrap().center();
    cx.simulate_click(select_all, Default::default());
    wait_for_browser(
        &browser,
        &mut cx,
        "select all did not update the editor",
        |view| {
            view.current()
                .unwrap()
                .state
                .editor
                .as_ref()
                .is_some_and(|e| e.selection == (0..6))
        },
    )?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, origin + point(px(25.), px(92.)))?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert_eq!(menu.items[0].label.as_ref(), "Cut");
        assert!(menu.items[0].command.is_none() && menu.items[1].command.is_none());
        assert!(
            !menu
                .items
                .iter()
                .any(|item| matches!(item.command, Some(Command::Search(_))))
        );
    })?;
    Ok(())
}

#[test]
fn editor_menu_targets_the_textarea_moved_under_the_pointer_on_mousedown() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <div id="surface" style="height:80px">SELECT 'Hello World!'</div>
        <style>textarea { position:absolute; left:0; top:0; opacity:0; transform:translateX(-300px) }</style>
        <textarea id="input">placeholder</textarea>
        <script>
        // Code editors paint their own selection and move a focused textarea
        // over it for the browser's native clipboard commands.
        input.focus();
        surface.onmousedown = e => {
            if (e.button !== 2) return;
            e.preventDefault();
            input.select();
            input.style.transform = 'translate(' + (e.clientX-2) + 'px,' + (e.clientY-2) + 'px)';
        };
        input.oncontextmenu = () => input.style.transform = '';
        input.oncopy = input.oncut = e => {
            e.clipboardData.setData('text/plain', 'Hello World!');
            e.preventDefault();
            document.title = e.type;
        };
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    let clipboard = cx.cx.clone();
    for (item, event) in [("context-item-1", "copy"), ("context-item-0", "cut")] {
        clipboard.write_to_clipboard(ClipboardItem::new_string("original".into()));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        open_menu(&browser, &mut cx, origin + point(px(80.), px(20.)))?;
        let command = cx.debug_bounds(item).unwrap().center();
        cx.simulate_click(command, Default::default());
        wait_for_browser(
            &browser,
            &mut cx,
            "editor clipboard command failed",
            |view| {
                view.current().unwrap().title() == event
                    && clipboard
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref()
                        == Some("Hello World!")
            },
        )?;
    }
    Ok(())
}

#[test]
fn editor_menu_copy_validates_the_original_selection_before_dispatch() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <input id="field" value="abcdef" style="width:200px;height:60px">
        <script>
        let menus = 0, copies = 0;
        field.oncontextmenu = () => {
            field.focus(); field.select();
            if (++menus === 1) setTimeout(() => {
                field.setSelectionRange(0, 1); document.title = 'Changed';
            }, 100);
        };
        field.oncopy = () => { ++copies; field.setSelectionRange(0, 3) };
        onkeydown = e => { if (e.key === 'F2') document.title = 'Copies ' + copies };
        </script>"#,
    )?;
    cx.write_to_clipboard(ClipboardItem::new_string("original".into()));
    for (count, expected) in [(0, "original"), (1, "abc")] {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(20.), px(25.));
        open_menu(&browser, &mut cx, position)?;
        if count == 0 {
            wait_for_browser(&browser, &mut cx, "selection did not change", |view| {
                view.current().unwrap().title() == "Changed"
            })?;
        }
        let copy = cx.debug_bounds("context-item-1").unwrap().center();
        cx.simulate_click(copy, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("f2");
        wait_for_browser(&browser, &mut cx, "no copy count", |view| {
            view.current().unwrap().title() == format!("Copies {count}")
        })?;
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(expected)
        );
    }
    Ok(())
}

#[test]
fn editor_menu_cut_follows_the_selection_left_by_the_event() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <input id="field" value="abcdef" style="width:200px;height:60px">
        <script>
        field.oncontextmenu = () => { field.focus(); field.select() };
        let keys = 0;
        field.onkeydown = e => {
            if (e.key === 'F2') document.title = keys + '|' + field.value;
            else ++keys;
        };
        field.oncut = () => queueMicrotask(() => field.setSelectionRange(1, 3));
        </script>"#,
    )?;
    cx.write_to_clipboard(ClipboardItem::new_string("original".into()));
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(20.), px(25.));
    open_menu(&browser, &mut cx, position)?;
    let cut = cx.debug_bounds("context-item-0").unwrap().center();
    cx.simulate_click(cut, Default::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("f2");
    wait_for_browser(
        &browser,
        &mut cx,
        "menu cut did not use the updated range",
        |view| view.current().unwrap().title() == "0|adef",
    )?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("bc")
    );
    Ok(())
}

#[test]
fn password_menu_pastes_after_an_unrelated_dom_change() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <input style="width:200px;height:60px" type="password"
            oninput="document.title = 'Length ' + this.value.length"><span id="hint"></span>
        <script>
        const password = document.querySelector('input');
        let pastes = 0;
        password.onpaste = () => { ++pastes; hint.textContent = 'Pasting' };
        password.oncontextmenu = () => setTimeout(() => {
            if (password.value.length) password.select();
            document.title = password.value.length ? 'Selected' : 'Updated';
        }, 75);
        onkeydown = () => document.title = 'Pastes ' + pastes;
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    cx.write_to_clipboard(ClipboardItem::new_string("abcd".into()));
    open_menu(&browser, &mut cx, origin + point(px(33.), px(28.)))?;
    wait_for_browser(&browser, &mut cx, "DOM did not change", |view| {
        view.current().unwrap().title() == "Updated"
    })?;
    let paste = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(paste, Default::default());
    wait_for_browser(&browser, &mut cx, "password paste did not apply", |view| {
        view.current().unwrap().title() == "Length 4"
    })?;

    // A real selection change invalidates the original command, even when
    // the watch receiver has not delivered an updated editor to the menu.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, origin + point(px(33.), px(28.)))?;
    wait_for_browser(&browser, &mut cx, "selection did not change", |view| {
        view.current().unwrap().title() == "Selected"
    })?;
    let paste = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(paste, Default::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("left");
    wait_for_browser(&browser, &mut cx, "no paste count", |view| {
        view.current().unwrap().title().starts_with("Pastes ")
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Pastes 1")
    })?;
    Ok(())
}

#[test]
fn menu_select_all_includes_non_text_children_of_contenteditable() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <style>body{margin:0}div{height:80px}</style>
        <div contenteditable><img>abc<img></div>
        <div contenteditable><img></div>
        <script>
        oninput = e => document.title = e.target.querySelector('img') ? 'image left' : 'removed';
        onkeydown = e => {
            if (e.key !== 'F2') return;
            const el = document.activeElement;
            const range = getSelection().getRangeAt(0);
            document.title = [range.startContainer === el, range.startOffset,
                range.endContainer === el, range.endOffset].join('/');
        };
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    for (y, expected) in [(25., "true/0/true/3"), (105., "true/0/true/1")] {
        open_menu(&browser, &mut cx, origin + point(px(150.), px(y)))?;
        let select = cx.debug_bounds("context-item-3").unwrap().center();
        cx.simulate_click(select, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let before = browser.update(&mut cx, |view, _, _| view.current().unwrap().title())?;
        cx.simulate_keystrokes("f2");
        wait_for_browser(&browser, &mut cx, "selection did not change", |view| {
            view.current().unwrap().title() != before
        })?;
        browser.update(&mut cx, |view, _, _| {
            assert_eq!(view.current().unwrap().title(), expected)
        })?;
        cx.simulate_keystrokes("backspace");
        wait_for_browser(
            &browser,
            &mut cx,
            "non-text children were not deleted",
            |view| view.current().unwrap().title() == "removed",
        )?;
    }
    Ok(())
}

#[test]
fn unsavable_cut_keeps_the_image_and_clipboard_for_menu_and_shortcut() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <div id="box" contenteditable style="height:100px"><img></div>
        <script>
        let cuts = 0;
        box.oncontextmenu = () => getSelection().selectAllChildren(box);
        box.oncut = () => ++cuts;
        onkeydown = e => {
            if (e.key === 'F2') document.title = cuts + '|' + box.innerHTML;
        };
        </script>"#,
    )?;
    cx.write_to_clipboard(ClipboardItem::new_string("keep me".into()));
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(150.), px(25.));
    open_menu(&browser, &mut cx, position)?;
    let cut = cx.debug_bounds("context-item-0").unwrap().center();
    cx.simulate_click(cut, Default::default());
    for count in 1..=2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if count == 2 {
            cx.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-x"
            } else {
                "ctrl-x"
            });
        }
        cx.simulate_keystrokes("f2");
        wait_for_browser(&browser, &mut cx, "cut did not reach the page", |view| {
            view.current()
                .unwrap()
                .title()
                .starts_with(&format!("{count}|"))
        })?;
        browser.update(&mut cx, |view, _, _| {
            assert_eq!(view.current().unwrap().title(), format!("{count}|<img>"));
        })?;
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("keep me")
        );
    }
    Ok(())
}

#[test]
fn readonly_menu_copy_stays_with_the_original_input() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <input id="first" readonly value="first text" style="width:200px;height:60px">
        <input id="second" value="second text">
        <script>
        first.oncontextmenu = () => {
            first.focus(); first.setSelectionRange(0, 5);
            setTimeout(() => {
                second.focus(); second.select(); document.title = 'Moved';
            }, 100);
        };
        document.oncopy = e => document.title = 'Copy ' + e.target.id;
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(20.), px(25.)))?;
    wait_for_browser(&browser, &mut cx, "focus did not move", |view| {
        view.current().unwrap().title() == "Moved"
    })?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "copy did not run", |view| {
        view.current().unwrap().title().starts_with("Copy ")
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Copy first")
    })?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("first")
    );
    Ok(())
}

#[test]
fn readonly_menu_copy_uses_the_selection_after_the_copy_event() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <input id="field" readonly value="abcdef" style="width:200px;height:60px">
        <input id="other" value="second">
        <script>
        field.oncontextmenu = () => { field.focus(); field.select() };
        let copies = 0;
        field.oncopy = e => {
            if (++copies === 1) field.setSelectionRange(0, 3);
            else if (copies === 2) { other.focus(); other.select() }
            else {
                e.clipboardData.setData('text/plain', 'custom');
                e.preventDefault();
            }
            document.title = 'Copy ' + copies;
        };
        </script>"#,
    )?;
    for (count, expected) in [(1, "abc"), (2, "second"), (3, "custom")] {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(20.), px(25.));
        open_menu(&browser, &mut cx, position)?;
        cx.simulate_keystrokes("down enter");
        wait_for_browser(&browser, &mut cx, "copy did not run", |view| {
            view.current().unwrap().title() == format!("Copy {count}")
        })?;
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(expected)
        );
    }
    Ok(())
}

#[test]
fn document_menu_copy_follows_focus_changed_by_the_copy_handler() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <p id="paragraph" style="margin:0;font:24px sans-serif">abc</p>
        <input id="field" value="xyz">
        <script>
        paragraph.oncontextmenu = () => getSelection().selectAllChildren(paragraph);
        document.oncopy = () => {
            field.focus();
            field.select();
            document.title = 'Copied';
        };
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(14.), px(18.)))?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "copy was not dispatched", |view| {
        view.current().unwrap().title() == "Copied"
    })?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("xyz")
    );
    Ok(())
}

#[test]
fn menu_copy_dispatches_in_the_frame_that_owns_the_selection() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<style>body{margin:0}iframe{display:block;border:0}</style>
        <iframe srcdoc="<body style='margin:0;font:24px sans-serif'><span>Child text</span></body>"
            onload="const child = this.contentWindow;
              child.getSelection().selectAllChildren(child.document.querySelector('span'));
              child.oncontextmenu = () => document.querySelector('button').focus();
              child.oncopy = () => document.title = 'child copy';
              document.title = 'Ready'"></iframe>
        <span id="parentText">Parent text</span><button>Other focus</button>
        <script>
        getSelection().selectAllChildren(document.getElementById('parentText'));
        oncopy = () => document.title = 'parent copy';
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(9.), px(12.)))?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert!(
            matches!(&menu.items[1].command, Some(Command::Search(text)) if text == "Child text")
        );
    })?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "copy was not dispatched", |view| {
        view.current().unwrap().title() != "Ready"
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "child copy")
    })?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Child text")
    );
    Ok(())
}

#[test]
fn page_menu_saves_the_live_document_as_markdown_and_pdf() -> Result<()> {
    use crate::downloads::DownloadState;

    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("Ready.md"), "existing file")?;
    let url = html_url(
        r#"<!doctype html><title>Ready</title>
        <style>
            @page { size: 4in 6in; margin: 0 }
            @media screen { .print { display: none } }
        </style>
        <h1>Original</h1><p class="print">Printed</p>
        <script>document.querySelector("h1").textContent = "Live report"</script>"#,
    );
    let (browser, mut cx) = open_url(url.clone(), Some(dir.path()))?;
    let position = cx.debug_bounds("moli-surface").unwrap().center();
    for (selector, filename) in [
        ("context-item-4", "Ready (1).md"),
        ("context-item-5", "Ready.pdf"),
    ] {
        open_menu(&browser, &mut cx, position)?;
        let button = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(button, Default::default());
        let path = dir.path().join(filename);
        wait_for_browser(&browser, &mut cx, "page export did not finish", |view| {
            view.host
                .downloads
                .entries
                .borrow()
                .iter()
                .any(|entry| match &entry.state {
                    DownloadState::Complete(saved) => saved == &path && entry.name == filename,
                    DownloadState::Failed(error) => panic!("Saving {filename} failed: {error}"),
                    _ => false,
                })
        })?;
        browser.update(&mut cx, |view, _, _| {
            assert!(view.popup.is_none());
            assert_eq!(view.current().unwrap().url(), url);
        })?;
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    assert_eq!(
        std::fs::read_to_string(dir.path().join("Ready.md"))?,
        "existing file"
    );
    let markdown = std::fs::read_to_string(dir.path().join("Ready (1).md"))?;
    assert!(markdown.contains("# Live report"), "{markdown}");
    assert!(!markdown.contains("Original"));
    let pdf = lopdf::Document::load(dir.path().join("Ready.pdf"))?;
    let text = pdf.extract_text(&[1])?;
    assert!(
        text.contains("Live report") && text.contains("Printed"),
        "{text}"
    );
    let page = pdf.get_dictionary(pdf.get_pages()[&1])?;
    let bounds = page.get(b"MediaBox")?.as_array()?;
    assert_eq!((bounds[2].as_float()?, bounds[3].as_float()?), (288., 432.));
    Ok(())
}

#[test]
fn save_link_downloads_without_navigating_the_page() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir()?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let link = format!("http://{}/sample.txt", server.local_addr()?);
    let html = format!(
        r#"<title>Ready</title><a download="report.csv" href="{link}"><span style="display:block;height:120px">Save</span></a>"#
    );
    let (browser, mut cx) = open_url(html_url(&html), Some(dir.path()))?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(20.), px(20.)))?;
    let serving = std::thread::spawn(move || -> Result<()> {
        let (mut client, _) = server.accept()?;
        let mut lines = BufReader::new(&client).lines();
        assert!(lines.next().unwrap()?.starts_with("GET /sample.txt "));
        for line in lines {
            if line?.is_empty() {
                break;
            }
        }
        client.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")?;
        Ok(())
    });
    let save = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(save, Default::default());
    let path = dir.path().join("report.csv");
    wait_for_browser(&browser, &mut cx, "download did not finish", |_| {
        path.exists()
    })?;
    serving.join().unwrap()?;
    assert_eq!(std::fs::read(path)?, b"hello");
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().title(), "Ready")
    })?;
    Ok(())
}

#[test]
fn page_supplied_urls_are_not_treated_as_address_bar_input() {
    for address in [
        "javascript:void(0)",
        "file:///private/secret",
        "data:text/html,test",
        "mailto:a@example.com",
    ] {
        let mut menu = ContextMenu::new(1, Point::default());
        menu.resource(
            &RendererViewportMenuResource {
                image_response: None,
                url: url::Url::parse(address).unwrap(),
                suggested_filename: None,
                initiator: None,
            },
            false,
            true,
        );
        assert_eq!(menu.items.len(), 1);
        assert!(matches!(
            menu.items[0].command,
            Some(Command::CopyAddress(_))
        ));
    }
}

#[test]
fn page_select_all_and_copy_shortcuts_copy_selectable_text_across_blocks() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title><body style="margin:0" oncopy="document.title='Copied'">
        <div>First</div><div style="user-select:none">Skip</div><div>Last</div>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    cx.simulate_click(origin + point(px(8.), px(8.)), Default::default());
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    wait_for_browser(&browser, &mut cx, "copy was not dispatched", |view| {
        view.current().unwrap().title() == "Copied"
    })?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("First\nLast")
    );
    Ok(())
}

#[test]
fn text_menu_only_applies_inside_the_selection_and_dispatches_copy() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <body style="margin:0;font:24px/36px sans-serif" oncopy="document.title='copied'">
        <div>Hello <span>world</span></div>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    let start = origin + point(px(1.), px(16.));
    let end = origin + point(px(300.), px(16.));
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Default::default());
    wait_for_browser(
        &browser,
        &mut cx,
        "drag did not highlight the text",
        |view| {
            let tab = view.current().unwrap();
            tab.connection.as_ref().unwrap().viewport.read(|frame| {
                // The viewport publishes the default selection background in BGRA.
                frame
                    .pixels
                    .is_some_and(|pixels| pixels.as_chunks::<4>().0.contains(&[255, 213, 180, 255]))
            }) == Some(true)
        },
    )?;
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    open_menu(&browser, &mut cx, origin + point(px(8.), px(12.)))?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert_eq!(menu.items[0].label.as_ref(), "Copy");
        assert!(
            matches!(&menu.items[1].command, Some(Command::Search(text)) if text == "Hello world")
        );
    })?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "copy event was not dispatched", |view| {
        view.current().unwrap().title() == "copied"
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    open_menu(&browser, &mut cx, origin + point(px(450.), px(210.)))?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert_eq!(menu.items[0].label.as_ref(), "Back");
    })?;
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Hello world")
    );
    Ok(())
}

#[test]
fn duplicate_navigates_directly_to_a_live_blob_url() -> Result<()> {
    let (browser, mut cx) = page(
        r#"<title>Ready</title>
        <button style="width:160px;height:80px">Open</button>
        <script>
        const blob = new Blob(['<title>Blob tab</title>'], {type: 'text/html'});
        document.querySelector('button').onclick = () => window.open(URL.createObjectURL(blob));
        </script>"#,
    )?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    cx.simulate_click(origin + point(px(34.), px(32.)), Default::default());
    wait_for_browser(&browser, &mut cx, "blob tab did not open", |view| {
        view.tabs
            .get(1)
            .is_some_and(|tab| tab.title() == "Blob tab")
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tab = cx.debug_bounds("tab-2").unwrap().center();
    open_menu(&browser, &mut cx, tab)?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else { panic!() };
        assert!(matches!(&menu.items[2].command, Some(Command::Duplicate(url)) if url.scheme() == "blob"));
    })?;
    let duplicate = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(duplicate, Default::default());
    wait_for_browser(&browser, &mut cx, "blob was not duplicated", |view| {
        view.tabs
            .get(2)
            .is_some_and(|tab| tab.title() == "Blob tab" && tab.url() == view.tabs[1].url())
    })?;
    Ok(())
}

#[test]
fn address_and_background_tab_menus_act_on_their_own_targets() -> Result<()> {
    let (browser, mut cx) = page("<title>Ready</title>")?;
    let field = cx.debug_bounds("address-field").unwrap().center();
    open_menu(&browser, &mut cx, field)?;
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    assert!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap()
            .starts_with("data:text/html,")
    );
    cx.dispatch_action(crate::browser::NewTab);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tab = cx.debug_bounds("tab-1").unwrap().center();
    open_menu(&browser, &mut cx, tab)?;
    // A foreground document can commit while the background tab's menu is open.
    browser.update(&mut cx, |view, _, _| {
        view.send(TabCommand::Navigate(Some(html_url(
            "<title>Foreground</title>",
        ))));
    })?;
    wait_for_browser(
        &browser,
        &mut cx,
        "foreground navigation did not commit",
        |view| view.current().unwrap().title() == "Foreground",
    )?;
    browser.update(&mut cx, |view, _, _| {
        assert!(matches!(view.popup, Some(Popup::Context(_))));
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let close = cx.debug_bounds("context-item-3").unwrap().center();
    cx.simulate_click(close, Default::default());
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.tabs.len(), 1);
        assert!(view.current().unwrap().show_new_tab_page);
        assert_eq!(view.closed.len(), 1);
    })?;
    Ok(())
}

#[test]
fn opening_a_relative_file_link_leaves_the_original_tab_selected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("start.html");
    std::fs::write(
        &path,
        r#"<title>Ready</title><a href="next.html"><span style="display:block;height:80px">Next</span></a>"#,
    )?;
    std::fs::write(dir.path().join("next.html"), "<title>Next</title>")?;
    let url = url::Url::from_file_path(path).unwrap();
    let (browser, mut cx) = open_url(url.to_string(), None)?;
    let origin = cx.debug_bounds("moli-surface").unwrap().origin;
    open_menu(&browser, &mut cx, origin + point(px(30.), px(20.)))?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "relative link did not open", |view| {
        view.tabs.get(1).is_some_and(|tab| tab.title() == "Next")
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().url(), url.as_str());
    })?;
    Ok(())
}

#[test]
fn opening_a_linked_bitmap_paints_the_response_and_keeps_each_referrer_policy() -> Result<()> {
    use axum::{Router, http::HeaderMap, response::Html, routing::get};

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
    let origin = format!("http://{}/", listener.local_addr()?);
    let source = format!("{origin}source?part=1");
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 12, image::Rgba([225, 40, 19, 255]))
        .write_to(&mut png, image::ImageFormat::Png)?;
    let expected = png.into_inner();
    let png = expected.clone();
    let (requests, responses) = std::sync::mpsc::channel();
    let app = Router::new()
        .route("/source", get(async || Html(r#"<body onload="document.title='Ready'">
            <a href="/landing" referrerpolicy="origin">
            <img src="/picture?id=1" width="160" height="80" referrerpolicy="unsafe-url"></a>"#)))
        .route("/picture", get(move |headers: HeaderMap| {
            let _ = requests.send(headers);
            let bytes = png.clone();
            async move { ([
                ("Content-Type", "image/png"),
                ("Content-Disposition", "inline; filename=\"photo.png\""),
                ("Cache-Control", "no-store"),
            ], bytes) }
        }))
        .route("/landing", get(async |headers: HeaderMap| {
            let referer = headers.get("referer").and_then(|value| value.to_str().ok()).unwrap_or_default();
            Html(format!("<title>Loaded|{referer}|</title><script>document.title += document.referrer</script>"))
        }));
    let server = runtime.spawn(async move { axum::serve(listener, app).await });
    let directory = tempfile::tempdir()?;
    let (browser, mut cx) = open_url(source.clone(), Some(directory.path()))?;
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(30.), px(20.));
    open_menu(&browser, &mut cx, position)?;
    browser.update(&mut cx, |view, _, _| {
        let Some(Popup::Context(menu)) = &view.popup else {
            panic!()
        };
        assert_eq!(menu.items[3].label.as_ref(), "Open image in new tab");
        assert_eq!(menu.items[4].label.as_ref(), "Copy image address");
        assert_eq!(menu.items[5].label.as_ref(), "Save image");
    })?;
    cx.simulate_keystrokes("down enter");
    wait_for_browser(&browser, &mut cx, "link did not open", |view| {
        view.tabs
            .get(1)
            .is_some_and(|tab| tab.title().starts_with("Loaded|"))
    })?;
    browser.update(&mut cx, |view, _, _| {
        assert_eq!(view.current().unwrap().url(), source);
        let tab = &view.tabs[1];
        assert_eq!(tab.url(), format!("{origin}landing"));
        assert_eq!(tab.title(), format!("Loaded|{origin}|{origin}"));
    })?;

    open_menu(&browser, &mut cx, position)?;
    let open = cx.debug_bounds("context-item-3").unwrap().center();
    cx.simulate_click(open, Default::default());
    let picture = format!("{origin}picture?id=1");
    verify_background_image(&browser, &mut cx, &source, &picture, [19, 40, 225, 255])?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let center = cx.debug_bounds("moli-surface").unwrap().center();
    open_menu(&browser, &mut cx, center)?;
    let save = cx.debug_bounds("context-item-2").unwrap().center();
    cx.simulate_click(save, Default::default());
    let saved = directory.path().join("photo.png");
    wait_for_browser(&browser, &mut cx, "bitmap document was not saved", |_| {
        saved.exists()
    })?;
    assert_eq!(std::fs::read(saved)?, expected);
    let requests: Vec<_> = responses.try_iter().collect();
    assert_eq!(requests.len(), 2, "one embedded image and one navigation");
    assert_eq!(requests[1]["referer"], source);
    server.abort();
    Ok(())
}

#[test]
fn opening_a_local_jpeg_paints_the_original_file() -> Result<()> {
    verify_local_image("photo.jpg")
}

#[test]
fn opening_a_local_gif_paints_the_original_file() -> Result<()> {
    verify_local_image("photo.gif")
}

fn verify_local_image(filename: &str) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("start.html");
    let photo = dir.path().join(filename);
    image::RgbImage::from_pixel(32, 24, image::Rgb([128, 128, 128])).save(&photo)?;
    std::fs::write(
        &path,
        format!(r#"<title>Ready</title><img src="{filename}">"#),
    )?;
    let source = url::Url::from_file_path(path).unwrap();
    let (browser, mut cx) = open_url(source.to_string(), None)?;
    let position = cx.debug_bounds("moli-surface").unwrap().origin + point(px(16.), px(16.));
    open_menu(&browser, &mut cx, position)?;
    cx.simulate_keystrokes("down enter");
    verify_background_image(
        &browser,
        &mut cx,
        source.as_str(),
        url::Url::from_file_path(photo).unwrap().as_str(),
        [128, 128, 128, 255],
    )
}

fn verify_background_image(
    browser: &WindowHandle<BrowserWindow>,
    cx: &mut VisualTestContext,
    source: &str,
    picture: &str,
    expected: [u8; 4],
) -> Result<()> {
    wait_for_browser(browser, cx, "image did not open", |view| {
        view.tabs
            .iter()
            .any(|tab| tab.url() == picture && tab.state.document.is_some())
    })?;
    browser.update(cx, |view, window, cx| {
        assert_eq!(view.current().unwrap().url(), source);
        let id = view
            .tabs
            .iter()
            .find(|tab| tab.url() == picture)
            .unwrap()
            .id;
        view.select_tab(id, window, cx);
    })?;
    cx.update(|window, cx| window.draw(cx).clear(cx));
    wait_for_browser(
        browser,
        cx,
        "image document did not paint the bitmap",
        |view| {
            let tab = view.current().unwrap();
            tab.connection.as_ref().unwrap().viewport.read(|frame| {
                let width = frame.layout.width as usize;
                let height = frame.layout.height as usize;
                let center = 4 * (width * (height / 2) + width / 2);
                Some(frame.document) == tab.state.document
                    && frame.pixels.is_some_and(|pixels| {
                        pixels.get(center..center + 4) == Some(expected.as_slice())
                    })
            }) == Some(true)
        },
    )?;
    Ok(())
}
