use super::*;

// The opener setters and closed-opener expectations also appear in Chromium's
// external/wpt/html/browsers/windows/auxiliary-browsing-contexts tests. These
// cases additionally observe the same browsing context through its CDP target.

pub(super) async fn open_auxiliary(
    addr: std::net::SocketAddr,
    opener: &mut TestCdpSocket,
    synchronous_script: &str,
) -> (String, TestCdpSocket) {
    open_auxiliary_with_url(addr, opener, "about:blank", synchronous_script).await
}

pub(super) async fn open_auxiliary_with_url(
    addr: std::net::SocketAddr,
    opener: &mut TestCdpSocket,
    url: &str,
    synchronous_script: &str,
) -> (String, TestCdpSocket) {
    let id = open_auxiliary_target(addr, opener, url, synchronous_script).await;
    let mut page = connect_dynamic_page(addr, &id).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    (id, page)
}

pub(super) async fn open_auxiliary_target(
    addr: std::net::SocketAddr,
    opener: &mut TestCdpSocket,
    url: &str,
    synchronous_script: &str,
) -> String {
    let baseline = fetch_server_json(addr, "/json/list").await;
    let ids: Vec<_> = baseline
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].clone())
        .collect();
    assert_eq!(
        evaluate_window_name_probe(
            opener,
            90,
            &format!(
                "window.p = open({}, 'actual-page'); {synchronous_script}; p.opener === window",
                json!(url)
            )
        )
        .await,
        true
    );
    let targets = wait_for_target_list(addr, "the exact initial Page is adopted", |targets| {
        targets.len() == ids.len() + 1
    })
    .await;
    targets.iter().find(|t| !ids.contains(&t["id"])).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn wait_for_value(page: &mut TestCdpSocket, expression: &str, expected: serde_json::Value) {
    timeout(Duration::from_secs(5), async {
        loop {
            if evaluate_window_name_probe(page, 900, expression).await == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{expression} did not become {expected}"));
}

pub(super) async fn resume_auxiliary(browser: &mut TestCdpSocket, target_id: &str) {
    let events = recv_until_match(browser, |message| {
        message["method"] == "Target.attachedToTarget"
            && message["params"]["targetInfo"]["targetId"] == target_id
    })
    .await;
    let session = events
        .iter()
        .find(|message| {
            message["method"] == "Target.attachedToTarget"
                && message["params"]["targetInfo"]["targetId"] == target_id
        })
        .unwrap()["params"]["sessionId"]
        .as_str()
        .unwrap();
    send_cdp_command(
        browser,
        21,
        "Runtime.runIfWaitingForDebugger",
        Some(session),
        json!({}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn borrowed_window_event_methods_use_the_receiver_page_for_listeners_and_dispatch() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>opener</p>") })),
        "borrowed-window-events",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("http://{fixture_addr}/"))
        .await;
    let (_id, _popup) = open_auxiliary(addr, &mut opener, "").await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            3,
            r#"
            (() => {
                const results = [];
                for (const [realm, target] of [[window, p], [p, window]]) {
                    const {addEventListener, dispatchEvent, removeEventListener} = realm.EventTarget.prototype;
                    const seen = [];
                    function listener(event) {
                        seen.push(this === target && event.target === target &&
                            event.currentTarget === target && event.composedPath()[0] === target);
                    }
                    addEventListener.call(target, 'verify', listener);
                    realm.dispatchEvent(new realm.Event('verify'));
                    const event = new realm.Event('verify');
                    dispatchEvent.call(target, event);
                    target.dispatchEvent(new target.Event('verify'));
                    removeEventListener.call(target, 'verify', listener);
                    dispatchEvent.call(target, new realm.Event('verify'));
                    results.push(event.target === target && event.currentTarget === null, seen);
                }
                return results;
            })()
            "#,
        )
        .await,
        json!([true, [true, true], true, [true, true]])
    );
    // Both the event name and the listener options can run script. The
    // destination Page owns the node by the time registration takes place.
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            4,
            r#"
            (() => {
                const results = [];
                for (const [home, other] of [[window, p], [p, window]]) {
                    const {addEventListener: add, removeEventListener: remove, dispatchEvent: dispatch} =
                        other.EventTarget.prototype;
                    const target = home.document.createElement('button');
                    home.document.body.append(target);
                    const seen = [];
                    function listener(event) {
                        seen.push(this === target && event.currentTarget === target && event.target === target);
                    }
                    add.call(target, 'move', listener, {
                        get capture() { other.document.body.append(target); return false; }
                    });
                    dispatch.call(target, new home.Event('move'));
                    remove.call(target, {
                        toString() { home.document.body.append(target); return 'move'; }
                    }, listener);
                    dispatch.call(target, new other.Event('move'));
                    results.push(seen, target.ownerDocument === home.document);
                }
                return results;
            })()
            "#,
        )
        .await,
        json!([[true], true, [true], true])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_borrowed_close_uses_the_window_receiver() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (b_id, _b) = open_auxiliary(addr, &mut opener, "p.name='b';window.b=p").await;
    let (c_id, mut c) = open_auxiliary(
        addr,
        &mut opener,
        "p.name='c';window.c=p;p.document.body.textContent='keep c'",
    )
    .await;

    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            2,
            "(() => {try {c.close.call({});return false} catch(e) {return e.name==='TypeError'}})()"
        )
        .await,
        true
    );
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            3,
            "c.close.call(window);c.close.call(b);[b.closed,c.closed]"
        )
        .await,
        json!([true, false])
    );
    wait_for_target_list(addr, "only the close receiver is removed", |targets| {
        !targets.iter().any(|t| t["id"] == b_id)
            && targets.iter().any(|t| t["id"] == c_id)
            && targets.iter().any(|t| t["id"] == opener_id)
    })
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut c, 2, "document.body.textContent").await,
        "keep c"
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn borrowed_set_attribute_updates_lazy_image_in_popup_document() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/image.svg",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#,
                    )
                }),
            )
            .fallback(get(|| async { axum::response::Html("<!doctype html>") })),
        "popup-lazy-image",
    );
    let (addr, server) = spawn_test_protocol_server_with_image_fetch_enabled(true).await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("http://{fixture_addr}/"))
        .await;
    let (_, mut popup) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut popup, 3, &format!("http://{fixture_addr}/popup"))
        .await;

    let messages = timeout(
        Duration::from_secs(5),
        send_cdp_command(
            &mut opener,
            4,
            "Runtime.evaluate",
            None,
            json!({"awaitPromise": true, "returnByValue": true, "expression": r#"(async () => {
                const image = p.document.createElement('img');
                image.loading = 'lazy';
                p.document.body.append(image);
                const loaded = new Promise(resolve => {
                    image.onload = () => resolve([image.complete, image.naturalWidth]);
                    image.onerror = () => resolve(['error']);
                });
                Element.prototype.setAttribute.call(image, 'src', '/image.svg');
                await Promise.resolve();
                image.loading = 'eager';
                return await loaded;
            })()"#}),
        ),
    )
    .await
    .expect("borrowed src setter should start the popup image request");
    let response = response_by_id(&messages, 4);
    assert_eq!(
        response["result"]["result"]["value"],
        json!([true, 4]),
        "{response}"
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_location_survives_invalid_history_traversal() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async {
            axum::response::Html("<title>navigation destination</title>")
        })),
        "auxiliary-invalid-history",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let parent_id = create_dynamic_target(&mut browser, 1).await;
    let mut parent = connect_dynamic_page(addr, &parent_id).await;
    send_cdp_command(&mut parent, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut parent, 2, &format!("{base}/parent")).await;
    for (own_realm, delta) in [
        (false, None),
        (false, Some(-999)),
        (false, Some(999)),
        (true, Some(-999)),
        (true, Some(999)),
    ] {
        let url = format!("{base}/first?ownRealm={own_realm}&delta={delta:?}");
        let navigation = if own_realm {
            format!(
                "p.Function({})()",
                json!(format!(
                    "location.href={}; history.go({})",
                    json!(url),
                    delta.unwrap()
                ))
            )
        } else {
            let history = delta.map_or(String::new(), |delta| format!("; p.history.go({delta})"));
            format!("p.location.href={} {history}", json!(url))
        };
        let (popup_id, mut popup) = open_auxiliary(addr, &mut parent, &navigation).await;
        wait_for_value(
            &mut popup,
            "[document.URL, document.readyState, document.title]",
            json!([url, "complete", "navigation destination"]),
        )
        .await;
        let messages = send_cdp_command(
            &mut popup,
            100,
            "Page.getNavigationHistory",
            None,
            json!({}),
        )
        .await;
        let history = &response_by_id(&messages, 100)["result"];
        let current = history["currentIndex"].as_u64().unwrap() as usize;
        assert_eq!(history["entries"][current]["url"], url, "{history}");
        send_cdp_command(
            &mut browser,
            200,
            "Target.closeTarget",
            None,
            json!({"targetId":popup_id}),
        )
        .await;
        let _ = popup.close(None).await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_document_adoption_keeps_completed_lifecycle() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_, mut child) = open_auxiliary(
        addr,
        &mut opener,
        "window.initialEvents=[];p.addEventListener('load',()=>initialEvents.push('load'));p.addEventListener('pageshow',()=>initialEvents.push('pageshow'))",
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 2, "initialEvents",).await,
        json!([]),
    );
    assert_eq!(
        evaluate_window_name_probe(&mut child, 3, "document.readyState").await,
        json!("complete"),
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_keeps_synchronous_state_and_both_window_proxies_across_navigation() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            axum::response::Html(format!("<h1>{}</h1>", uri.path()))
        })),
        "auxiliary-page-identity",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    evaluate_window_name_probe(
        &mut opener,
        3,
        "sessionStorage.setItem('seed','creator'); true",
    )
    .await;
    let (_, mut child) = open_auxiliary(
        addr,
        &mut opener,
        r#"
        p.initial = 17;
        p.document.body.textContent = 'initial';
        window.savedDocument = p.document;
        window.savedFunction = p.Function('return document.body.textContent');
        p.received=[];
        p.onmessage=p.Function('event','received.push(event.data)');
        p.postMessage('before-adoption','*');
        p.setTimeout(p.Function('window.timerReady=true'),0);
        sessionStorage.setItem('seed', 'parent-only')
    "#,
    )
    .await;
    assert_eq!(evaluate_window_name_probe(&mut child, 2,
        "[initial, document.body.textContent, origin, document.baseURI, document.referrer, sessionStorage.getItem('seed'), isSecureContext]"
    ).await, json!([17, "initial", base, format!("{base}/parent"), format!("{base}/parent"), "creator", true]));
    wait_for_value(
        &mut child,
        "[received,window.timerReady]",
        json!([["before-adoption"], true]),
    )
    .await;
    evaluate_window_name_probe(
        &mut child,
        3,
        "document.body.textContent='child'; window.savedOpener=opener; true",
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            4,
            "[p.document===savedDocument, p.document.body.textContent, p.savedOpener===window]"
        )
        .await,
        json!([true, "child", true])
    );
    navigate_dynamic_page_and_wait_for_load(&mut child, 4, &format!("{base}/new-child")).await;
    // The first same-origin navigation retains the function's Window, whose
    // document binding now points to the new Document. Explicit old handles
    // still refer to the initial Document.
    assert_eq!(evaluate_window_name_probe(&mut opener, 5,
        "[savedDocument.body.textContent, savedFunction(), p.document.querySelector('h1').textContent, p.opener===window]"
    ).await, json!(["child", "/new-child", "/new-child", true]));
    evaluate_window_name_probe(&mut child, 5, "window.savedOpener=opener; true").await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 6, &format!("{base}/new-parent")).await;
    assert_eq!(evaluate_window_name_probe(&mut child, 6,
        "[savedOpener===opener, opener.location.pathname, opener.document.querySelector('h1').textContent]"
    ).await, json!([true, "/new-parent", "/new-parent"]));
    send_cdp_command(
        &mut browser,
        2,
        "Target.closeTarget",
        None,
        json!({"targetId":opener_id}),
    )
    .await;
    wait_for_target_list(addr, "opener removed", |targets| {
        !targets.iter().any(|t| t["id"] == opener_id)
    })
    .await;
    wait_for_value(
        &mut child,
        "[opener===null,savedOpener.closed]",
        json!([true, true]),
    )
    .await;
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_messages_and_rejections_reach_the_actual_page() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>page</p>") })),
        "auxiliary-page-messages",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    let (_, mut child) = open_auxiliary(addr, &mut opener, "").await;
    evaluate_window_name_probe(
        &mut child,
        2,
        r#"
        window.received=[];
        onmessage=e=>received.push([e.data,e.origin,e.source===opener]);
        onunhandledrejection=e=>{e.preventDefault();opener.rejected.push(e.reason)};
        window.rejectInChild=()=>Promise.reject('child-rejection'); true
    "#,
    )
    .await;
    evaluate_window_name_probe(
        &mut opener,
        3,
        r#"
        window.rejected=[];window.received=[];
        onmessage=e=>received.push([e.data,e.origin,e.source===p]);
        p.postMessage('default'); postMessage.call(p,'borrowed','*');
        p.rejectInChild(); true
    "#,
    )
    .await;
    wait_for_value(
        &mut child,
        "received",
        json!([["default", base, true], ["borrowed", base, true]]),
    )
    .await;
    wait_for_value(&mut opener, "rejected", json!(["child-rejection"])).await;
    evaluate_window_name_probe(&mut child, 3, "opener.postMessage('reply','*');true").await;
    wait_for_value(&mut opener, "received", json!([["reply", base, true]])).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opener_listener_runs_on_the_initial_blank_window_with_its_inherited_origin() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_id, _popup) = open_auxiliary(addr, &mut opener, "").await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            2,
            r#"
            (() => {
                const calls = [];
                const listener = function(event) {
                    calls.push(this === p && event.target === p && event.currentTarget === p &&
                        event.composedPath()[0] === p);
                };
                p.addEventListener('verify', listener);
                p.dispatchEvent(new p.Event('verify'));
                p.removeEventListener('verify', listener);
                p.dispatchEvent(new p.Event('verify'));
                return [p.opener === window, p.origin === origin, calls];
            })()
            "#,
        )
        .await,
        json!([true, true, [true]])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_created_by_a_link_has_the_live_opener() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>page</p>") })),
        "auxiliary-page-link",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    for (index, from_child) in [false, true].into_iter().enumerate() {
        let baseline = fetch_server_json(addr, "/json/list").await;
        let ids: Vec<_> = baseline
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].clone())
            .collect();
        evaluate_window_name_probe(
            &mut opener,
            10 + index as u64,
            &format!(
                r#"
            (()=>{{ window.linkOpener = window;
            if ({from_child}) {{
              const f=document.createElement('iframe');document.body.append(f);
              window.linkOpener=f.contentWindow;
            }}
            linkOpener.marker=27;
            const a=linkOpener.document.createElement('a');
            a.rel='opener';a.target='_blank';a.href={};
            linkOpener.document.body.append(a);a.click();return true; }})()
        "#,
                json!(format!("{base}/child"))
            ),
        )
        .await;
        let targets = wait_for_target_list(addr, "link creates auxiliary Page", |t| {
            t.len() == ids.len() + 1
        })
        .await;
        let id = targets.iter().find(|t| !ids.contains(&t["id"])).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut child = connect_dynamic_page(addr, &id).await;
        send_cdp_command(&mut child, 1, "Page.enable", None, json!({})).await;
        wait_for_value(&mut child, "location.pathname", json!("/child")).await;
        assert_eq!(
            evaluate_window_name_probe(
                &mut child,
                2,
                "opener.marker===27 && (opener.childRef=window)===window"
            )
            .await,
            true
        );
        assert_eq!(
            evaluate_window_name_probe(
                &mut opener,
                20 + index as u64,
                "linkOpener.childRef.opener===linkOpener"
            )
            .await,
            true
        );
        navigate_dynamic_page_and_wait_for_load(&mut child, 3, &format!("{base}/after-link")).await;
        assert_eq!(
            evaluate_window_name_probe(
                &mut opener,
                30 + index as u64,
                "linkOpener.childRef.location.pathname"
            )
            .await,
            "/after-link"
        );
        send_cdp_command(
            &mut browser,
            10 + index as u64,
            "Target.closeTarget",
            None,
            json!({"targetId":id}),
        )
        .await;
        wait_for_target_list(addr, "linked auxiliary closes", |t| {
            !t.iter().any(|t| t["id"] == id)
        })
        .await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_inherited_sandbox_keeps_opaque_origins_distinct() {
    // Chromium's sandbox-inherit-to-blank-document WPT cases distinguish a
    // newly sandboxed opaque origin from an escaped popup inheriting its creator.
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>page</p>") })),
        "auxiliary-page-sandbox",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let target = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &target).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture_addr}/parent"))
        .await;
    for (index, (flags, expected)) in [
        ("allow-scripts allow-popups", "SecurityError"),
        (
            "allow-scripts allow-popups allow-same-origin",
            "about:blank",
        ),
        (
            "allow-scripts allow-popups allow-popups-to-escape-sandbox",
            "about:blank",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let html = "<script>const w=open('about:blank','_blank');let result;try{result=w.document.URL}catch(e){result=e.name};parent.postMessage(result,'*')</script>";
        evaluate_window_name_probe(
            &mut page,
            10 + index as u64,
            &format!(
                r#"
            (()=>{{window.results=[];onmessage=e=>results.push(e.data);
            const f=document.createElement('iframe');f.sandbox={};f.srcdoc={};
            document.body.append(f);return true;}})()
        "#,
                json!(flags),
                json!(html)
            ),
        )
        .await;
        wait_for_value(&mut page, "results", json!([expected])).await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_javascript_url_runs_after_the_opening_script() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_, mut child) = open_auxiliary_with_url(
        addr,
        &mut opener,
        "javascript:opener.initialResult=[opener.openingFinished,window===opener.popup,opener!==window];void(0)",
        "window.popup=p;window.openingFinished=true",
    )
    .await;
    wait_for_value(
        &mut opener,
        "window.initialResult",
        json!([true, true, true]),
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut child, 2, "location.href").await,
        json!("about:blank"),
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_cross_origin_surface_delivers_messages_and_blocks_javascript_navigation() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>page</p>") })),
        "auxiliary-page-cross-origin",
    );
    let base = format!("http://{fixture_addr}");
    let cross = format!("http://localhost:{}", fixture_addr.port());
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    let (child_id, mut child) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("{cross}/child")).await;
    evaluate_window_name_probe(
        &mut child,
        3,
        "window.received=[];onmessage=e=>received.push([e.data,e.origin,e.source===opener]);true",
    )
    .await;
    evaluate_window_name_probe(&mut opener, 3, "p.postMessage('cross','*');true").await;
    wait_for_value(&mut child, "received", json!([["cross", base, true]])).await;
    evaluate_window_name_probe(
        &mut child,
        30,
        "window.f=document.createElement('iframe');document.body.append(f);true",
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 30, "[p.length,p[0].parent===p,p[0].top===p]")
            .await,
        json!([1, true, true])
    );
    evaluate_window_name_probe(&mut child, 31, "f.remove();true").await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            31,
            "(()=>{try{return p[0]}catch(e){return e.name}})()"
        )
        .await,
        "SecurityError"
    );
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            4,
            r#"
        (()=>{
          const attempt=f=>{try{f();return 'allowed'}catch(e){return e.name}};
          return [p.closed,p.top===p,p.parent===p,p.opener===window,p.length,
            attempt(()=>p.document),
            attempt(()=>Object.getOwnPropertyDescriptor(window,'document').get.call(p)),
            attempt(()=>p.location.href),
            attempt(()=>p.location='javascript:window.crossOriginScriptRan=true'),
            attempt(()=>p.location.href=' \nJaVaScRiPt:window.crossOriginScriptRan=true'),
            attempt(()=>p.location.replace('java\tscript:window.crossOriginScriptRan=true'))];
        })()
    "#
        )
        .await,
        json!([
            false,
            true,
            true,
            true,
            0,
            "SecurityError",
            "SecurityError",
            "SecurityError",
            "SecurityError",
            "SecurityError",
            "SecurityError"
        ])
    );
    assert_eq!(
        evaluate_window_name_probe(&mut child, 4, "window.crossOriginScriptRan===true").await,
        false
    );
    evaluate_window_name_probe(
        &mut opener,
        5,
        &format!("p.location.replace({});true", json!(format!("{base}/back"))),
    )
    .await;
    recv_until_match(&mut child, |m| m["method"] == "Page.loadEventFired").await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 6, "p.location.pathname").await,
        "/back"
    );
    navigate_dynamic_page_and_wait_for_load(&mut child, 7, &format!("{cross}/child")).await;
    send_cdp_command(
        &mut browser,
        2,
        "Target.closeTarget",
        None,
        json!({"targetId":child_id}),
    )
    .await;
    wait_for_target_list(addr, "cross-origin child removed", |targets| {
        !targets.iter().any(|t| t["id"] == child_id)
    })
    .await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            7,
            "[p.closed,p.parent===null,p.top===null,p.length]"
        )
        .await,
        json!([true, true, true, 0])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_history_stays_provisional_until_document_navigation() {
    // Blink NavigationApi::HasEntriesAndEventsDisabled and FrameLoader's
    // initial-empty-document state are independent from the CDP placeholder.
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async {
            axum::response::Html("<p>real document</p>")
        })),
        "auxiliary-initial-history",
    );
    let parent_url = format!("http://{fixture_addr}/parent");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let parent_id = create_dynamic_target(&mut browser, 1).await;
    let mut parent = connect_dynamic_page(addr, &parent_id).await;
    send_cdp_command(&mut parent, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut parent, 2, &parent_url).await;
    for (index, operation) in [
        "",
        "location.hash='one'",
        "history.pushState({value:1},'', 'about:blank#one')",
        "history.replaceState({value:1},'', 'about:blank#one')",
        "history.pushState({value:1},'', '')",
        "history.pushState({value:1},'', null)",
        "document.open();document.write('<p>written</p>');document.close()",
    ]
    .into_iter()
    .enumerate()
    {
        let (child_id, mut child) = open_auxiliary(addr, &mut parent,
            "window.initialHistory=[p.history.length,p.navigation.entries().length,p.navigation.currentEntry]").await;
        assert_eq!(
            evaluate_window_name_probe(&mut parent, 100, "initialHistory").await,
            json!([1, 0, null])
        );
        let snapshot = "[history.length,navigation.entries().length,navigation.currentEntry,navigation.canGoBack,navigation.canGoForward,document.baseURI]";
        let initial = json!([1, 0, null, false, false, parent_url]);
        assert_eq!(
            evaluate_window_name_probe(&mut child, 3, snapshot).await,
            initial
        );
        assert_eq!(evaluate_window_name_probe(&mut child, 4, r#"(()=>{
            const check=url=>{try{history.pushState(null,'',url);return 'allowed'}catch(e){return e.name}};
            return [check('#forbidden'),check('/forbidden')];
        })()"#).await, json!(["SecurityError","SecurityError"]));
        evaluate_window_name_probe(&mut child, 5,
            "window.events=[];for(const type of ['navigate','currententrychange','navigatesuccess'])navigation.addEventListener(type,()=>events.push(type));true").await;
        assert_eq!(
            evaluate_window_name_probe(
                &mut child,
                6,
                &format!("(()=>{{{operation};return true}})()")
            )
            .await,
            true
        );
        assert_eq!(
            evaluate_window_name_probe(&mut child, 7, snapshot).await,
            initial,
            "{operation}"
        );
        assert_eq!(
            evaluate_window_name_probe(&mut child, 8, "events").await,
            json!([]),
            "{operation}"
        );
        let before =
            send_cdp_command(&mut child, 9, "Page.getNavigationHistory", None, json!({})).await;
        let before = before.iter().find(|message| message["id"] == 9).unwrap();
        assert_eq!(
            before["result"]["entries"].as_array().unwrap().len(),
            1,
            "{operation}: {before}"
        );
        assert_eq!(before["result"]["entries"][0]["userTypedURL"], "");
        assert_eq!(before["result"]["entries"][0]["transitionType"], "link");
        let destination = format!("http://{fixture_addr}/real-{index}");
        if operation.is_empty() {
            evaluate_window_name_probe(
                &mut parent,
                10,
                &format!("p.location.replace({}); true", json!(destination)),
            )
            .await;
            wait_for_value(&mut child, "document.URL", json!(destination)).await;
        } else {
            navigate_dynamic_page_and_wait_for_load(&mut child, 10, &destination).await;
        }
        assert_eq!(
            evaluate_window_name_probe(
                &mut child,
                11,
                "[history.length,navigation.entries().length,navigation.currentEntry.url,navigation.activation.from]"
            )
            .await,
            json!([1, 1, destination, null])
        );
        let after =
            send_cdp_command(&mut child, 12, "Page.getNavigationHistory", None, json!({})).await;
        let after = after.iter().find(|message| message["id"] == 12).unwrap();
        assert_eq!(
            after["result"]["entries"].as_array().unwrap().len(),
            1,
            "{operation}: {after}"
        );
        send_cdp_command(
            &mut browser,
            10 + index as u64,
            "Target.closeTarget",
            None,
            json!({"targetId":child_id}),
        )
        .await;
        wait_for_target_list(addr, "initial-history child closed", |targets| {
            !targets.iter().any(|t| t["id"] == child_id)
        })
        .await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_reload_commits_to_the_entry_pushed_while_waiting_for_headers() {
    use axum::http::StatusCode;
    use axum::response::{Html, IntoResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    for fail in [true, false] {
        let requested = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let started = requested.clone();
        let gate = release.clone();
        let requests = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route("/", get(|| async { Html(r#"<iframe src="/a"></iframe>"#) }))
            .route(
                "/a",
                get(move || {
                    let attempt = requests.fetch_add(1, Ordering::SeqCst);
                    let started = started.clone();
                    let gate = gate.clone();
                    async move {
                        if attempt == 1 {
                            started.notify_one();
                            gate.notified().await;
                            if fail {
                                return (
                                    StatusCode::NOT_FOUND,
                                    [("content-disposition", "attachment")],
                                    "error",
                                )
                                    .into_response();
                            }
                        }
                        let policy = if attempt == 1 {
                            "no-referrer"
                        } else {
                            "strict-origin-when-cross-origin"
                        };
                        (
                            [("cache-control", "no-store"), ("referrer-policy", policy)],
                            Html(format!("<title>a{attempt}</title>")),
                        )
                            .into_response()
                    }
                }),
            );
        let (fixture, _fixture) = spawn_dedicated_fixture_server(router, "pending-child-reload");
        let (addr, server) = spawn_test_protocol_server().await;
        let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
            .await
            .unwrap();
        let id = create_dynamic_target(&mut browser, 1).await;
        let mut page = connect_dynamic_page(addr, &id).await;
        send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
        navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture}/")).await;
        let before = evaluate_window_name_probe(
            &mut page,
            3,
            r#"
            frames[0].history.replaceState(1, '');
            window.keys = [frames[0].navigation.currentEntry.key];
            window.outgoing = frames[0].navigation.activation;
            frames[0].location.reload();
            history.length
        "#,
        )
        .await;
        timeout(Duration::from_secs(5), requested.notified())
            .await
            .unwrap();
        let unchanged = evaluate_window_name_probe(
            &mut page,
            4,
            r#"
            frames[0].history.pushState(2, '', '/b');
            keys.push(frames[0].navigation.currentEntry.key);
            frames[0].navigation.activation === outgoing
        "#,
        )
        .await;
        assert_eq!(unchanged, json!(true));
        if !fail {
            evaluate_window_name_probe(&mut page, 5, r#"
                frames[0].addEventListener('pagehide', () => { frames[0].history.scrollRestoration = 'manual' })
            "#).await;
        }
        release.notify_one();
        let length = before.as_u64().unwrap() + 1;
        let view = r#"(() => {
            const doc = document.querySelector('iframe').contentDocument;
            if (!doc) return null;
            const w = frames[0], nav = w.navigation;
            return [doc.title, w.history.state, history.length, keys.indexOf(nav.currentEntry.key),
                    keys.indexOf(nav.activation?.from?.key), nav.entries().map(e => e.sameDocument)];
        })()"#;
        if fail {
            wait_for_value(
                &mut page,
                "document.querySelector('iframe').contentDocument === null",
                json!(true),
            )
            .await;
        } else {
            wait_for_value(
                &mut page,
                view,
                json!(["a1", null, length, 1, 1, [false, true]]),
            )
            .await;
            assert_eq!(
                evaluate_window_name_probe(
                    &mut page,
                    6,
                    "frames[0].navigation.entries()[0].url === location.origin + '/a'",
                )
                .await,
                json!(true)
            );
        }
        evaluate_window_name_probe(&mut page, 7, "history.back()").await;
        wait_for_value(
            &mut page,
            view,
            json!(["a2", 1, length, 0, 1, [true, false]]),
        )
        .await;
        evaluate_window_name_probe(&mut page, 8, "history.forward()").await;
        wait_for_value(
            &mut page,
            view,
            json!(["a3", null, length, 1, 0, [false, true]]),
        )
        .await;
        abort_test_cdp_server(server).await;
    }
}

fn history_redirect_routes() -> Router {
    use axum::http::StatusCode;
    use axum::response::{Html, IntoResponse, Redirect};
    use std::sync::atomic::{AtomicBool, Ordering};

    let first = Arc::new(AtomicBool::new(true));
    Router::new()
        .route("/redirect", get(|| async { Redirect::temporary("/a") }))
        .route("/go", get(|| async { Redirect::temporary("/d") }))
        .route(
            "/round",
            get(move || {
                let redirect = first.swap(false, Ordering::Relaxed);
                async move {
                    if redirect {
                        (StatusCode::FOUND, [("location", "/auth")]).into_response()
                    } else {
                        Html("<title>/round</title>").into_response()
                    }
                }
            }),
        )
        .route(
            "/auth",
            get(|| async { (StatusCode::FOUND, [("location", "/round")]) }),
        )
        .fallback(get(|uri: axum::http::Uri| async move {
            Html(format!("<title>{}</title>", uri.path()))
        }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reload_preserves_same_document_traversal_unless_redirected_to_another_resource() {
    let (fixture, _server) =
        spawn_dedicated_fixture_server(history_redirect_routes(), "history-reload");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    // A redirect back to /a gives the two entries equal URLs and distinct documents.
    for (destination, final_path, same) in [
        ("/b", "/b", true),
        ("/redirect", "/a", false),
        ("/round", "/round", true),
    ] {
        let id = create_dynamic_target(&mut browser, 1).await;
        let mut page = connect_dynamic_page(addr, &id).await;
        send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
        navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture}/a")).await;
        let keys = evaluate_window_name_probe(
            &mut page,
            3,
            &format!(
                r#"window.oldRealm = true;
                   history.replaceState({{draft:1}}, '', '/a');
                   history.pushState({{draft:2}}, '', '{destination}');
                   history.scrollRestoration = 'manual';
                   navigation.updateCurrentEntry({{state:7}});
                   navigation.entries().slice(-2).map(e => e.key)"#
            ),
        )
        .await;
        let response = send_cdp_command(&mut page, 4, "Page.reload", None, json!({})).await;
        assert!(response_by_id(&response, 4)["error"].is_null());
        wait_for_value(
            &mut page,
            "!window.oldRealm && document.title",
            json!(final_path),
        )
        .await;
        let draft = same.then_some(2);
        assert_eq!(
            evaluate_window_name_probe(&mut page, 5, "window.marker = 42; [history.state?.draft, navigation.currentEntry.getState(), navigation.currentEntry.key, navigation.entries().at(-2).sameDocument, history.scrollRestoration]").await,
            json!([draft, 7, keys[1], same, if same { "manual" } else { "auto" }])
        );
        let history =
            send_cdp_command(&mut page, 6, "Page.getNavigationHistory", None, json!({})).await;
        let history = &response_by_id(&history, 6)["result"];
        let index = history["currentIndex"].as_u64().unwrap() as usize;
        let back = send_cdp_command(
            &mut page,
            7,
            "Page.navigateToHistoryEntry",
            None,
            json!({"entryId":history["entries"][index-1]["id"]}),
        )
        .await;
        assert_eq!(response_by_id(&back, 7)["result"], json!({}));
        let view = "[location.pathname, history.state?.draft, navigation.currentEntry.key, window.marker === 42]";
        wait_for_value(&mut page, view, json!(["/a", 1, keys[0], same])).await;
        evaluate_window_name_probe(&mut page, 8, "history.forward()").await;
        wait_for_value(&mut page, view, json!([final_path, draft, keys[1], same])).await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigation_api_traversal_keeps_its_target_when_the_cursor_moves() {
    let (fixture, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            axum::response::Html(format!("<title>{}</title>", uri.path()))
        })),
        "history-step",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let id = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &id).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture}/a")).await;
    let target = evaluate_window_name_probe(
        &mut page,
        3,
        "history.pushState(1, '', '/target'); navigation.currentEntry.key",
    )
    .await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 4, &format!("http://{fixture}/source"))
        .await;
    // The selected step is one step back at request time and two steps
    // back after the synchronous push. Both forward entries must survive.
    let forward = evaluate_window_name_probe(
        &mut page,
        5,
        r#"navigation.traverseTo(navigation.entries().at(-2).key);
           history.pushState(2, '', '/later');
           navigation.entries().slice(-2).map(e => e.key)"#,
    )
    .await;
    wait_for_value(
        &mut page,
        "[document.title, history.state, ...navigation.entries().slice(-3).map(e => e.key), navigation.currentEntry.key]",
        json!(["/target", 1, target, forward[0], forward[1], target]),
    )
    .await;
    evaluate_window_name_probe(&mut page, 6, "navigation.forward(); undefined").await;
    wait_for_value(
        &mut page,
        "[document.title, navigation.currentEntry.key, navigation.canGoForward]",
        json!(["/source", forward[0], true]),
    )
    .await;
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigation_api_forward_appends_the_destination_when_its_step_is_pruned() {
    check_pruned_forward_step("history.back()").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigation_api_forward_restores_a_pruned_step_skipped_on_the_way_back() {
    // Depart from a sibling in the same Document. Forward still selects /a.
    check_pruned_forward_step("history.pushState(3, '', '/a2'); history.go(-2)").await;
}

async fn check_pruned_forward_step(back: &str) {
    use axum::response::Html;
    use tokio::sync::Notify;

    let requested = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let started = requested.clone();
    let gate = release.clone();
    let (fixture, _fixture) = spawn_dedicated_fixture_server(
        Router::new()
            .route(
                "/a",
                get(move || {
                    let started = started.clone();
                    let gate = gate.clone();
                    async move {
                        started.notify_one();
                        gate.notified().await;
                        Html("<title>/a</title><p>Forward destination</p>")
                    }
                }),
            )
            .route(
                "/waiting",
                get(move || {
                    let requested = requested.clone();
                    async move { requested.notified().await }
                }),
            )
            .route(
                "/pushed",
                get(move || {
                    release.notify_one();
                    async {}
                }),
            )
            .fallback(get(|uri: axum::http::Uri| async move {
                Html(format!("<title>{}</title>", uri.path()))
            })),
        "history-pruned-step",
    );
    let base = format!("http://{fixture}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let id = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &id).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("{base}/b")).await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 3, &format!("{base}/before")).await;
    // Only the forward traversal requests the gated URL.
    let before = evaluate_window_name_probe(
        &mut page,
        4,
        "history.replaceState(1, '', '/a'); navigation.updateCurrentEntry({state: 9}); [navigation.currentEntry.key, navigation.currentEntry.id]",
    )
    .await;
    evaluate_window_name_probe(&mut page, 5, back).await;
    wait_for_value(&mut page, "document.title", json!("/b")).await;
    // Another Runtime.evaluate on this session waits for the pending
    // traversal. Let the live page change the cursor while /a is in flight.
    evaluate_window_name_probe(
        &mut page,
        6,
        r#"fetch('/waiting').then(() => {
               history.pushState(2, '', '/new');
               return fetch('/pushed');
           });
           navigation.forward(); undefined"#,
    )
    .await;
    wait_for_value(
        &mut page,
        "[location.pathname, document.title, document.body?.textContent, navigation.currentEntry.key, navigation.currentEntry.id, history.state, navigation.currentEntry.getState()]",
        json!(["/a", "/a", "Forward destination", before[0], before[1], 1, 9]),
    )
    .await;
    let messages =
        send_cdp_command(&mut page, 8, "Page.getNavigationHistory", None, json!({})).await;
    let history = &response_by_id(&messages, 8)["result"];
    let entries = history["entries"].as_array().unwrap();
    assert_eq!(history["currentIndex"], entries.len() - 1);
    let tail = &entries[entries.len() - 3..];
    for (entry, path) in tail.iter().zip(["/b", "/new", "/a"]) {
        assert_eq!(entry["url"], format!("{base}{path}"));
    }
    evaluate_window_name_probe(&mut page, 9, "history.back()").await;
    wait_for_value(
        &mut page,
        "[document.title, history.state]",
        json!(["/new", 2]),
    )
    .await;
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_traversal_replaces_the_item_and_keeps_both_history_neighbors() {
    check_redirected_traversal("/go", "/d", false, "history.back()").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_traversal_discards_page_state_even_when_the_url_returns_to_the_target() {
    for back in [
        "history.back()",
        "navigation.back(); undefined",
        "navigation.traverseTo(navigation.entries().at(-2).key); undefined",
    ] {
        check_redirected_traversal("/round", "/round", false, back).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_traversal_keeps_joint_steps_in_sync() {
    check_redirected_traversal("/go", "/d", true, "history.back()").await;
}

async fn check_redirected_traversal(target: &str, final_path: &str, child_step: bool, back: &str) {
    let (fixture, _server) = spawn_dedicated_fixture_server(
        history_redirect_routes().route(
            "/a",
            get(|| async {
                axum::response::Html(r#"<title>/a</title><iframe src="/i"></iframe>"#)
            }),
        ),
        "history-redirect",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let id = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &id).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture}/a")).await;
    let identity = "[navigation.currentEntry.key, navigation.currentEntry.id]";
    let before = evaluate_window_name_probe(
        &mut page,
        3,
        &format!(
            r#"history.replaceState(1, '');
               history.pushState(2, '', '{target}');
               history.scrollRestoration = 'manual';
               navigation.updateCurrentEntry({{state: 3}});
               {identity}"#
        ),
    )
    .await;
    if child_step {
        evaluate_window_name_probe(&mut page, 12, "frames[0].history.pushState(9, '', '/i2')")
            .await;
    }
    navigate_dynamic_page_and_wait_for_load(&mut page, 4, &format!("http://{fixture}/c")).await;
    evaluate_window_name_probe(&mut page, 5, back).await;
    wait_for_value(&mut page, "document.title", json!(final_path)).await;
    let redirected = evaluate_window_name_probe(&mut page, 6, identity).await;
    assert_ne!(redirected[0], before[0]);
    assert_ne!(redirected[1], before[1]);
    let state = r#"[
        history.state, navigation.currentEntry.getState(),
        navigation.entries().at(-3).sameDocument, navigation.canGoForward, history.scrollRestoration
    ]"#;
    assert_eq!(
        evaluate_window_name_probe(&mut page, 7, state).await,
        json!([null, null, false, true, "auto"])
    );

    let messages =
        send_cdp_command(&mut page, 8, "Page.getNavigationHistory", None, json!({})).await;
    let history = &response_by_id(&messages, 8)["result"];
    let index = history["currentIndex"].as_u64().unwrap() as usize;
    let first = index - usize::from(child_step);
    for step in first..=index {
        assert_eq!(
            history["entries"][step]["url"],
            format!("http://{fixture}{final_path}")
        );
    }
    let back = send_cdp_command(
        &mut page,
        9,
        "Page.navigateToHistoryEntry",
        None,
        json!({"entryId":history["entries"][first - 1]["id"]}),
    )
    .await;
    assert_eq!(response_by_id(&back, 9)["result"], json!({}));
    wait_for_value(
        &mut page,
        "[location.pathname, document.title, history.state]",
        json!(["/a", "/a", 1]),
    )
    .await;
    evaluate_window_name_probe(&mut page, 10, "history.forward()").await;
    wait_for_value(&mut page, "document.title", json!(final_path)).await;
    assert_eq!(
        evaluate_window_name_probe(&mut page, 11, identity).await,
        redirected
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn navigating_to_a_forward_url_pushes_a_fresh_entry() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            axum::response::Html(format!("<title>{}</title>", uri.path()))
        })),
        "browser-history-operation",
    );
    let a = format!("http://{fixture_addr}/a");
    let b = format!("http://{fixture_addr}/b");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &a).await;
    let (_, mut child) = open_auxiliary_with_url(addr, &mut opener, &a, "").await;
    wait_for_value(&mut child, "document.title", json!("/a")).await;
    for page in [&mut child, &mut opener] {
        assert_eq!(
            evaluate_window_name_probe(page, 2, "navigation.activation.from === null").await,
            true
        );
        navigate_dynamic_page_and_wait_for_load(page, 3, &b).await;
        let old_key = evaluate_window_name_probe(
            page,
            4,
            "history.replaceState({draft:7}, ''); navigation.currentEntry.key",
        )
        .await;
        let messages =
            send_cdp_command(page, 5, "Page.getNavigationHistory", None, json!({})).await;
        let result = &response_by_id(&messages, 5)["result"];
        let index = result["currentIndex"].as_u64().unwrap() as usize;
        let entries = &result["entries"];
        let snapshot =
            "[history.state, navigation.currentEntry.key, navigation.activation.navigationType]";
        for (target, title) in [(index - 1, "/a"), (index, "/b"), (index - 1, "/a")] {
            let messages = send_cdp_command(
                page,
                6,
                "Page.navigateToHistoryEntry",
                None,
                json!({"entryId": entries[target]["id"]}),
            )
            .await;
            assert_eq!(response_by_id(&messages, 6)["result"], json!({}));
            wait_for_value(page, "document.title", json!(title)).await;
            if target == index {
                assert_eq!(
                    evaluate_window_name_probe(page, 7, snapshot).await,
                    json!([{"draft":7}, old_key, "traverse"]),
                );
            }
        }

        // The URL, destination index and resulting length are identical to forward().
        navigate_dynamic_page_and_wait_for_load(page, 8, &b).await;
        let fresh = evaluate_window_name_probe(page, 9, snapshot).await;
        assert_eq!(fresh[0], json!(null));
        assert_ne!(fresh[1], old_key);
        assert_eq!(fresh[2], "push");
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_navigation_entries_follow_the_browser_history_cursor() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            axum::response::Html(format!("<title>{}</title>", uri.path()))
        })),
        "auxiliary-navigation-history",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    let (_, mut child) = open_auxiliary_with_url(addr, &mut opener, &format!("{base}/a"), "").await;
    wait_for_value(&mut child, "document.title", json!("/a")).await;
    let snapshot = r#"[
        p.history.length, p.navigation.currentEntry.index,
        p.navigation.canGoBack, p.navigation.canGoForward,
        p.navigation.entries().map(entry => new URL(entry.url).pathname)
    ]"#;
    for (action, path, expected) in [
        (
            "open('/b', 'actual-page') === p",
            "/b",
            json!([2, 1, true, false, ["/a", "/b"]]),
        ),
        (
            "p.location.assign('/c'); true",
            "/c",
            json!([3, 2, true, false, ["/a", "/b", "/c"]]),
        ),
        (
            "p.history.go(-2); true",
            "/a",
            json!([3, 0, false, true, ["/a", "/b", "/c"]]),
        ),
        (
            "open('/d', 'actual-page') === p",
            "/d",
            json!([2, 1, true, false, ["/a", "/d"]]),
        ),
    ] {
        assert_eq!(
            evaluate_window_name_probe(&mut opener, 3, action).await,
            true
        );
        wait_for_value(&mut child, "document.title", json!(path)).await;
        assert_eq!(
            evaluate_window_name_probe(&mut opener, 4, snapshot).await,
            expected,
            "{action}"
        );
    }
    let foreign = format!("http://localhost:{}/foreign", fixture_addr.port());
    navigate_dynamic_page_and_wait_for_load(&mut child, 5, &foreign).await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut child,
            6,
            "navigation.entries().map(entry => entry.url)"
        )
        .await,
        json!([foreign])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_document_adoption_keeps_closed_window_name() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_, _child) = open_auxiliary(addr, &mut opener, "").await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 4, "p.close();p.name").await,
        json!("actual-page"),
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_auxiliary_name_is_retained_and_ignores_writes_after_conversion() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>parent</p>") })),
        "auxiliary-closed-name",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let parent_id = create_dynamic_target(&mut browser, 1).await;
    let mut parent = connect_dynamic_page(addr, &parent_id).await;
    send_cdp_command(&mut parent, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(
        &mut parent,
        2,
        &format!("http://{fixture_addr}/parent"),
    )
    .await;
    for by_protocol in [false, true] {
        let (child_id, mut child) = open_auxiliary(addr, &mut parent, "p.name='kept'").await;
        assert_eq!(
            evaluate_window_name_probe(&mut child, 2, "name").await,
            "kept"
        );
        if by_protocol {
            send_cdp_command(
                &mut browser,
                10,
                "Target.closeTarget",
                None,
                json!({"targetId":child_id}),
            )
            .await;
        } else {
            evaluate_window_name_probe(&mut parent, 10, "p.close();true").await;
        }
        wait_for_target_list(addr, "the named popup is closed", |targets| {
            !targets.iter().any(|target| target["id"] == child_id)
        })
        .await;
        assert_eq!(
            evaluate_window_name_probe(
                &mut parent,
                11,
                r#"(()=>{
            const before=p.name; let converted=0;
            p.name={toString(){converted++;return 'ignored'}};
            return [p.closed,before,p.name,converted];
        })()"#
            )
            .await,
            json!([true, "kept", "kept", 1])
        );
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_browser_and_noopener_blank_documents_keep_their_committed_history() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>loaded</p>") })),
        "explicit-blank-history",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let parent_id = create_dynamic_target(&mut browser, 1).await;
    let mut parent = connect_dynamic_page(addr, &parent_id).await;
    send_cdp_command(&mut parent, 1, "Page.enable", None, json!({})).await;
    assert_eq!(
        evaluate_window_name_probe(&mut parent, 2, "history.length").await,
        1
    );
    navigate_dynamic_page_and_wait_for_load(
        &mut parent,
        3,
        &format!("http://{fixture_addr}/parent"),
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut parent, 4, "history.length").await,
        2
    );
    for read_before_navigation in [false, true] {
        let mut child = open_noopener_blank(addr, &mut parent).await;
        assert_noopener_blank_history(fixture_addr, &mut child, read_before_navigation).await;
    }
    let mut child = open_noopener_blank(addr, &mut parent).await;
    let blank = evaluate_window_name_probe(
        &mut child,
        2,
        "history.pushState(1, '', 'about:blank#one'); navigation.entries().map(e => [e.url, e.key])",
    )
    .await;
    assert_eq!(blank[0][0], "about:blank");
    assert_eq!(blank[1][0], "about:blank#one");
    navigate_dynamic_page_and_wait_for_load(&mut child, 3, &format!("http://{fixture_addr}/child"))
        .await;
    evaluate_window_name_probe(
        &mut child,
        4,
        "navigation.traverseTo(navigation.entries()[0].key); undefined",
    )
    .await;
    wait_for_value(
        &mut child,
        "[location.href, navigation.currentEntry.key]",
        json!(["about:blank", blank[0][1]]),
    )
    .await;

    let mut child = open_noopener_blank(addr, &mut parent).await;
    let foreign = format!("http://localhost:{}/foreign", fixture_addr.port());
    navigate_dynamic_page_and_wait_for_load(&mut child, 7, &foreign).await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut child,
            8,
            "[navigation.activation.from, navigation.entries().map(entry=>entry.url)]"
        )
        .await,
        json!([null, [foreign]])
    );
    abort_test_cdp_server(server).await;
}

async fn open_noopener_blank(
    addr: std::net::SocketAddr,
    parent: &mut TestCdpSocket,
) -> TestCdpSocket {
    let before = fetch_server_json(addr, "/json/list")
        .await
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        evaluate_window_name_probe(
            parent,
            5,
            "window.open('about:blank','independent','noopener')===null"
        )
        .await,
        true
    );
    let targets = wait_for_target_list(addr, "a noopener page is created", |targets| {
        targets.len() == before.len() + 1
    })
    .await;
    let child_id = targets
        .iter()
        .find(|target| !before.iter().any(|old| old["id"] == target["id"]))
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let mut child = connect_dynamic_page(addr, child_id).await;
    send_cdp_command(&mut child, 1, "Page.enable", None, json!({})).await;
    child
}

async fn assert_noopener_blank_history(
    fixture_addr: std::net::SocketAddr,
    child: &mut TestCdpSocket,
    read_before_navigation: bool,
) {
    if read_before_navigation {
        assert_eq!(
            evaluate_window_name_probe(child, 2, "history.length").await,
            1
        );
        assert_eq!(
            evaluate_window_name_probe(child, 20, "navigation.entries().map(entry=>entry.url)")
                .await,
            json!(["about:blank"])
        );
    }
    let history = send_cdp_command(child, 3, "Page.getNavigationHistory", None, json!({})).await;
    let entry = &response_by_id(&history, 3)["result"]["entries"][0];
    assert_eq!(entry["userTypedURL"], "about:blank");
    assert_eq!(entry["transitionType"], "link");
    let destination = format!("http://{fixture_addr}/child");
    navigate_dynamic_page_and_wait_for_load(child, 4, &destination).await;
    assert_eq!(
        evaluate_window_name_probe(child, 5, "history.length").await,
        2
    );
    let history = send_cdp_command(child, 6, "Page.getNavigationHistory", None, json!({})).await;
    let entries = response_by_id(&history, 6)["result"]["entries"]
        .as_array()
        .unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry["url"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["about:blank", destination.as_str()]
    );
    assert_eq!(
        evaluate_window_name_probe(
            child,
            21,
            "[navigation.activation.from?.url, navigation.entries().map(entry=>entry.url)]"
        )
        .await,
        json!(["about:blank", ["about:blank", destination]])
    );
    // The committed blank has no same-document mutation to publish its step.
    // It must remain selectable by the Navigation API in both bootstrap modes.
    let entries = evaluate_window_name_probe(
        child,
        22,
        "navigation.updateCurrentEntry({state: 7}); navigation.entries().map(e => [e.url, e.key, e.id])",
    )
    .await;
    let current = "[location.href, navigation.currentEntry?.key, navigation.currentEntry?.id]";
    evaluate_window_name_probe(child, 23, "navigation.back(); undefined").await;
    wait_for_value(child, current, entries[0].clone()).await;
    evaluate_window_name_probe(child, 24, "navigation.forward(); undefined").await;
    wait_for_value(child, current, entries[1].clone()).await;
    assert_eq!(
        evaluate_window_name_probe(child, 25, "navigation.currentEntry.getState()").await,
        7
    );
    let cross_origin_destination = format!("http://localhost:{}/foreign", fixture_addr.port());
    navigate_dynamic_page_and_wait_for_load(child, 26, &cross_origin_destination).await;
    assert_eq!(
        evaluate_window_name_probe(child, 27, "navigation.entries().map(entry=>entry.url)").await,
        json!([cross_origin_destination])
    );
    assert_eq!(
        evaluate_window_name_probe(child, 28, "navigation.activation.from === null").await,
        true,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_domain_updates_follow_the_creator() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async {
            axum::response::Html("<!doctype html><p>domain</p>")
        })),
        "auxiliary-domain",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(
        &mut opener,
        2,
        &format!("http://{fixture_addr}/parent"),
    )
    .await;
    let (_, _child) = open_auxiliary(addr, &mut opener, "").await;
    assert_eq!(evaluate_window_name_probe(&mut opener,3,
        "document.domain='127.0.0.1';[p.document.domain,p.document.body.ownerDocument===p.document]").await,json!(["127.0.0.1",true]));
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_blank_reload_preserves_origin_storage_and_fallback_base() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>parent</p>") })),
        "auxiliary-blank-reload",
    );
    let base = format!("http://{fixture_addr}");
    let parent_url = format!("{base}/parent");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let parent_id = create_dynamic_target(&mut browser, 1).await;
    let mut parent = connect_dynamic_page(addr, &parent_id).await;
    send_cdp_command(&mut parent, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut parent, 2, &parent_url).await;
    evaluate_window_name_probe(
        &mut parent,
        3,
        "sessionStorage.setItem('seed','creator');true",
    )
    .await;
    for browser_reload in [false, true] {
        let (child_id, mut child) = open_auxiliary(
            addr,
            &mut parent,
            "p.document.body.textContent='old';window.oldDocument=p.document",
        )
        .await;
        evaluate_window_name_probe(
            &mut child,
            2,
            "document.head.innerHTML='<base href=\"https://different.test/base/\">';true",
        )
        .await;
        if browser_reload {
            send_cdp_command(&mut child, 3, "Page.reload", None, json!({})).await;
        } else {
            evaluate_window_name_probe(&mut child, 3, "location.reload();true").await;
        }
        wait_for_value(&mut child, "document.body.textContent", json!("")).await;
        let referrer = if browser_reload {
            format!("{base}/")
        } else {
            String::new()
        };
        let document_base = if browser_reload {
            parent_url.as_str()
        } else {
            "https://different.test/base/"
        };
        assert_eq!(evaluate_window_name_probe(&mut child, 4,
            "[origin,document.baseURI,document.referrer,sessionStorage.getItem('seed'),history.length,navigation.entries().map(e=>e.url)]").await,
            json!([base,document_base,referrer,"creator",1,["about:blank"]]));
        assert_eq!(evaluate_window_name_probe(&mut parent, 4,
            "[p.document!==oldDocument,oldDocument.body.textContent,p.document.body.textContent,p.opener===window]").await,
            json!([true,"old","",true]));
        // A later explicit browser navigation creates a new opaque origin.
        navigate_dynamic_page_and_wait_for_load(&mut child, 5, "about:blank").await;
        assert_eq!(evaluate_window_name_probe(&mut child, 6,
            "[origin,document.baseURI,(()=>{try{return sessionStorage.getItem('seed')}catch(e){return e.name}})()]").await,
            json!(["null","about:blank","SecurityError"]));
        send_cdp_command(
            &mut browser,
            20,
            "Target.closeTarget",
            None,
            json!({"targetId":child_id}),
        )
        .await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_cross_origin_functions_and_descriptors_use_each_accessing_realm() {
    // Chromium's cross-origin-objects.html WPT checks local Function.prototype,
    // distinct per-observer functions, and shared Window/Location identity.
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async { axum::response::Html("<p>page</p>") })),
        "auxiliary-cross-origin-realms",
    );
    let base = format!("http://{fixture_addr}");
    let cross = format!("http://localhost:{}", fixture_addr.port());
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    let (child_id, mut child) =
        open_auxiliary(addr, &mut opener, "p.name='target';window.w=p").await;
    let (_, mut observer) = open_auxiliary(addr, &mut opener, "p.name='observer'").await;
    evaluate_window_name_probe(&mut observer, 2, "window.w=opener.w;true").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("{cross}/child")).await;
    evaluate_window_name_probe(
        &mut child,
        3,
        "window.received=[];onmessage=e=>received.push([e.data,e.origin,e.source===opener]);true",
    )
    .await;
    let realm_probe = r#"
        (()=>{
          window.remoteClose=w.close;
          window.remoteLocation=w.location;
          window.remoteParentGetter=Object.getOwnPropertyDescriptor(w,'parent').get;
          window.remoteHrefSetter=Object.getOwnPropertyDescriptor(w.location,'href').set;
          const functions=[w.postMessage,w.close,w.focus,w.blur,w.location.replace,
            remoteParentGetter,remoteHrefSetter,
            Object.getOwnPropertyDescriptor(w,'location').get,
            Object.getOwnPropertyDescriptor(w,'location').set];
          return [functions.every(f=>Object.getPrototypeOf(f)===Function.prototype),
            Object.getPrototypeOf(Object.getOwnPropertyDescriptor(w,'parent'))===Object.prototype,
            Object.getPrototypeOf(Object.getOwnPropertyDescriptor(w.location,'href'))===Object.prototype,
            remoteClose===w.close,
            remoteParentGetter===Object.getOwnPropertyDescriptor(w,'parent').get,
            remoteHrefSetter===Object.getOwnPropertyDescriptor(w.location,'href').set,
            Reflect.ownKeys(w.location).includes('href'),
            Reflect.ownKeys(w.location).includes('replace')];
        })()
    "#;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 3, realm_probe).await,
        json!([true, true, true, true, true, true, true, true])
    );
    assert_eq!(
        evaluate_window_name_probe(&mut observer, 3, realm_probe).await,
        json!([true, true, true, true, true, true, true, true])
    );
    assert_eq!(evaluate_window_name_probe(&mut observer, 4,
        "[w===opener.w,remoteLocation===opener.remoteLocation,remoteClose!==opener.remoteClose,remoteParentGetter!==opener.remoteParentGetter,remoteHrefSetter!==opener.remoteHrefSetter]"
    ).await, json!([true,true,true,true,true]));
    evaluate_window_name_probe(
        &mut opener,
        4,
        r#"
        Object.getPrototypeOf(w.postMessage).__moliRealmProbe=73;
        Object.getPrototypeOf(Object.getPrototypeOf(w.postMessage)).__moliObjectRealmProbe=91;
        w.postMessage('opener','*');true
    "#,
    )
    .await;
    assert_eq!(evaluate_window_name_probe(&mut child, 4,
        "[Function.prototype.__moliRealmProbe===undefined,Object.prototype.__moliObjectRealmProbe===undefined]"
    ).await, json!([true,true]));
    assert_eq!(evaluate_window_name_probe(&mut observer, 5,
        "[Function.prototype.__moliRealmProbe===undefined,Object.prototype.__moliObjectRealmProbe===undefined]"
    ).await, json!([true,true]));
    wait_for_value(&mut child, "received", json!([["opener", base, true]])).await;
    evaluate_window_name_probe(&mut observer, 6, "w.postMessage('observer','*');true").await;
    wait_for_value(
        &mut child,
        "received",
        json!([["opener", base, true], ["observer", base, false]]),
    )
    .await;
    evaluate_window_name_probe(&mut observer, 7, "w.close();true").await;
    wait_for_target_list(addr, "cross-origin close retains its target", |targets| {
        !targets.iter().any(|t| t["id"] == child_id)
    })
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut observer, 8, "[w.closed,w.parent===null,w.length]").await,
        json!([true, true, 0])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_page_adoption_preserves_native_node_and_owner_document_identity() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_, _child) = open_auxiliary(addr, &mut opener, "").await;
    assert_eq!(evaluate_window_name_probe(&mut opener, 2, r#"(()=>{
        window.div=document.createElement('div');
        window.span=document.createElement('span');div.append(span);
        p.document.body.append(div);
        return [div.ownerDocument===p.document,span.ownerDocument===p.document,p.document.body.firstChild===div,div.ownerDocument===document,div.ownerDocument.defaultView===p,p.document.defaultView===p];
    })()"#).await, json!([true,true,true,false,true,true]));
    assert_eq!(evaluate_window_name_probe(&mut opener, 3, r#"(()=>{
        document.body.append(div);
        return [div.ownerDocument===document,span.ownerDocument===document,document.body.lastChild===div];
    })()"#).await, json!([true,true,true]));
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_same_origin_popup_commit_preserves_window_and_replaces_document() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            if uri.path() == "/child/dir" {
                tokio::time::sleep(Duration::from_millis(200)).await;
                axum::response::Html(
                    "<script>window.serverMarker=typeof marker;</script><p>child</p>",
                )
            } else {
                axum::response::Html("<p>parent</p>")
            }
        })),
        "review-initial-popup-state",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/source/start")).await;
    let baseline = fetch_server_json(addr, "/json/list").await;
    let ids: Vec<_> = baseline
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["id"].clone())
        .collect();
    assert_eq!(evaluate_window_name_probe(&mut opener, 3, r#"
        window.p=open('/child/dir','initial-state');p.marker=73;
        window.oldPerformance=p.performance;window.oldPerformanceTiming=oldPerformance.timing;
        window.oldTimeOrigin=oldPerformance.timeOrigin;oldPerformance.mark('initial-window');
        p.onload=()=>{
            p.onloadMarker=91;
            const navigation=p.performance.getEntriesByType('navigation')[0];
            p.clockAtLoad={now:p.performance.now(),loadStart:navigation.loadEventStart,
                legacyLoadStart:p.performance.timing.loadEventStart,loadEnd:navigation.loadEventEnd};
        };
        p.addEventListener('load',()=>p.listenerMarker=92);window.oldArray=p.Array;
        window.oldDocument=p.document;oldDocument.body.innerHTML='<span id=old>initial</span>';
        oldDocument.addEventListener('retained',()=>p.oldDocumentMarker=93);window.oldFilter=()=>1;
        window.oldWalker=oldDocument.createTreeWalker(oldDocument.body,1,oldFilter);true"#).await, true);
    let targets = wait_for_target_list(addr, "review popup published", |targets| {
        targets.len() == ids.len() + 1
    })
    .await;
    let child_id = targets
        .iter()
        .find(|target| !ids.contains(&target["id"]))
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let mut child = connect_dynamic_page(addr, child_id).await;
    send_cdp_command(&mut child, 1, "Page.enable", None, json!({})).await;
    wait_for_value(
        &mut child,
        "typeof window.serverMarker === 'string'",
        json!(true),
    )
    .await;
    wait_for_value(&mut child, "document.readyState", json!("complete")).await;
    // Chromium reuses this initial Window, but shuts down the outgoing
    // Document's execution context. Retaining that Document preserves its
    // DOM and TreeWalker identity without granting event-dispatch authority.
    let observed = evaluate_window_name_probe(
        &mut opener,
        4,
        r#"(() => {
        const event = new p.Event('retained');
        const dispatched = oldDocument.dispatchEvent(event);
        return [p.marker??null,p.serverMarker,p.Array===oldArray,p.document!==oldDocument,
            oldDocument.URL,oldDocument.getElementById('old').textContent,p.onloadMarker,
            oldWalker.filter===oldFilter,oldWalker.nextNode().textContent,p.listenerMarker,
            p.oldDocumentMarker??null,dispatched,event.target===null,event.currentTarget===null,
            p.performance===oldPerformance,p.performance.timing===oldPerformanceTiming,
            p.performance.timeOrigin===oldTimeOrigin,
            p.performance.getEntriesByName('initial-window').length===1,
            p.clockAtLoad.loadStart>=150,p.clockAtLoad.legacyLoadStart-oldTimeOrigin>=149,
            p.clockAtLoad.now+1>=p.clockAtLoad.loadStart,p.clockAtLoad.loadEnd===0];
    })()"#,
    )
    .await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("{base}/replacement")).await;
    let subsequent = evaluate_window_name_probe(
        &mut opener,
        5,
        "[p.marker??null,p.Array===oldArray,p.document!==oldDocument]",
    )
    .await;
    abort_test_cdp_server(server).await;
    assert_eq!(
        observed,
        json!([
            73,
            "number",
            true,
            true,
            "about:blank",
            "initial",
            91,
            true,
            "initial",
            92,
            null,
            false,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true,
            true
        ]),
        "first same-origin commit keeps the Window and intrinsics, while retiring the old Document"
    );
    assert_eq!(
        subsequent,
        json!([null, false, true]),
        "later navigation must replace the Window's realm"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_isolated_popup_commit_keeps_its_performance_clock() {
    let response_gate = std::sync::Arc::new(tokio::sync::Notify::new());
    let fixture_gate = response_gate.clone();
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(move |uri: axum::http::Uri| {
            let gate = fixture_gate.clone();
            async move {
                let body = if uri.path() == "/child" {
                    gate.notified().await;
                    "<!doctype html><p id=committed>child</p>"
                } else {
                    "<!doctype html><p>parent</p>"
                };
                (
                    [
                        ("cross-origin-opener-policy", "same-origin"),
                        ("cross-origin-embedder-policy", "require-corp"),
                    ],
                    axum::response::Html(body),
                )
            }
        })),
        "initial-isolated-popup-clock",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/opener")).await;

    let child_id = open_auxiliary_target(
        addr,
        &mut opener,
        &format!("{base}/child"),
        r#"
        window.probeClock = view => {
            const samples = Array.from({length: 512}, () => view.performance.now());
            const onGrid = (value, scale) => Math.abs(value * scale - Math.round(value * scale)) < 1e-7;
            return samples.every(value => onGrid(value, 200)) &&
                samples.some(value => !onGrid(value, 10));
        };
        window.initialClock = p.performance;
        window.initialOrigin = initialClock.timeOrigin;
        window.initialMark = initialClock.mark('initial-clock');
        window.initialNow = initialClock.now();
        window.initialDocument = p.document;
        window.initialIsolation = p.crossOriginIsolated;
        window.initialPrecision = probeClock(p);
        "#,
    )
    .await;
    // Page.enable can start the navigation and wait for the gated response.
    // Release it after the opener has sampled the initial Window.
    let mut child = connect_dynamic_page(addr, &child_id).await;
    send_cdp_command_without_wait(&mut child, 1, "Page.enable", None, json!({})).await;
    response_gate.notify_one();
    recv_until_id(&mut child, 1).await;
    wait_for_value(
        &mut child,
        "document.getElementById('committed')?.textContent",
        json!("child"),
    )
    .await;
    wait_for_value(
        &mut child,
        "performance.getEntriesByType('navigation')[0]?.loadEventEnd > 0",
        json!(true),
    )
    .await;
    let observed = evaluate_window_name_probe(
        &mut opener,
        3,
        r#"(() => {
            const performance = p.performance;
            const navigation = performance.getEntriesByType('navigation')[0];
            const event = new p.Event('after-commit');
            return {
                committed: p.document !== initialDocument,
                isolated: initialIsolation && p.crossOriginIsolated,
                precision: initialPrecision && probeClock(p),
                samePerformance: performance === initialClock,
                sameOrigin: performance.timeOrigin === initialOrigin,
                sameMark: performance.getEntriesByName('initial-clock')[0] === initialMark,
                ordered: navigation.loadEventEnd >= navigation.loadEventStart &&
                    navigation.loadEventStart >= initialNow &&
                    event.timeStamp >= navigation.loadEventEnd &&
                    performance.now() >= event.timeStamp
            };
        })()"#,
    )
    .await;
    abort_test_cdp_server(server).await;
    assert_eq!(
        observed,
        json!({
            "committed": true, "isolated": true, "precision": true, "samePerformance": true,
            "sameOrigin": true, "sameMark": true, "ordered": true,
        }),
    );
}

async fn open_adoption_pages() -> (
    DedicatedFixtureServer,
    tokio::task::JoinHandle<()>,
    TestCdpSocket,
    TestCdpSocket,
) {
    let (fixture_addr, fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async {
            axum::response::Html("<!doctype html><p>loaded</p>")
        })),
        "auxiliary-adoption",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(
        &mut opener,
        2,
        &format!("http://{fixture_addr}/parent"),
    )
    .await;
    let (_, mut child) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("http://{fixture_addr}/popup"))
        .await;
    (fixture, server, opener, child)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_adoption_during_dispatch_preserves_only_live_registrations() {
    let (_fixture, server, mut opener, _child) = open_adoption_pages().await;
    let order = evaluate_window_name_probe(
        &mut opener,
        3,
        r#"(() => {
            const log = [];
            const fire = button => {
                button.dispatchEvent(new Event('click'));
                return log.splice(0);
            };
            const button = document.body.appendChild(document.createElement('button'));
            const controller = new AbortController();
            const removed = () => log.push('removed');
            button.addEventListener('click', () => {
                log.push('move');
                p.document.body.append(button);
                controller.abort();
                button.removeEventListener('click', removed);
                button.addEventListener('click', () => log.push('added'));
                button.onclick = () => log.push('replacement');
            }, {once: true});
            button.addEventListener('click', function (e) {
                log.push(this === button && e.currentTarget === button ? 'second' : 'wrong target');
            });
            button.onclick = () => log.push('old');
            button.addEventListener('click', removed);
            button.addEventListener('click', () => log.push('aborted'), {signal: controller.signal});

            const capture = document.body.appendChild(document.createElement('button'));
            capture.addEventListener('click', () => {
                p.document.body.append(capture);
                capture.addEventListener('click', () => log.push('new bubble'));
            }, true);
            capture.addEventListener('click', () => log.push('capture'), true);
            capture.setAttribute('onclick', "window.opener.bubbled = true");
            return [fire(button), fire(button), fire(capture), window.bubbled];
        })()"#,
    )
    .await;
    abort_test_cdp_server(server).await;
    assert_eq!(
        order,
        json!([
            ["move", "second", "replacement"],
            ["second", "replacement", "added"],
            ["capture", "new bubble"],
            true
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_adoption_during_isolated_dispatch_follows_the_native_target() {
    let (_fixture, server, mut opener, _child) = open_adoption_pages().await;
    evaluate_window_name_probe(
        &mut opener,
        3,
        r#"window.log = [];
        // Make the opener's cached node index refer to a different popup node.
        p.document.body.append(p.document.createElement('span'));
        const button = document.body.appendChild(document.createElement('button'));
        button.id = 'move';
        const removed = () => log.push('removed');
        button.addEventListener('nested', () => {
            log.push('nested');
            button.removeEventListener('x', removed);
        });
        button.addEventListener('x', () => {
            log.push('first');
            p.document.body.append(button);
            button.dispatchEvent(new Event('nested'));
        }, {once: true});
        button.addEventListener('x', function (event) {
            log.push(this === button && event.currentTarget === button ? 'second' : 'wrong target');
        });
        button.addEventListener('x', removed);
        true"#,
    )
    .await;
    let tree = send_cdp_command(&mut opener, 4, "Page.getFrameTree", None, json!({})).await;
    let world = send_cdp_command(
        &mut opener,
        5,
        "Page.createIsolatedWorld",
        None,
        json!({
            "frameId": response_by_id(&tree, 4)["result"]["frameTree"]["frame"]["id"],
            "worldName": "dispatch"
        }),
    )
    .await;
    let fired = send_cdp_command(
        &mut opener,
        6,
        "Runtime.evaluate",
        None,
        json!({
            "contextId": response_by_id(&world, 5)["result"]["executionContextId"],
            "expression": "document.getElementById('move').dispatchEvent(new Event('x'))"
        }),
    )
    .await;
    assert_eq!(response_by_id(&fired, 6)["result"]["result"]["value"], true);
    let log = evaluate_window_name_probe(&mut opener, 7, "log").await;
    abort_test_cdp_server(server).await;
    assert_eq!(log, json!(["first", "nested", "second"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_adopted_listeners_keep_their_source_frame_lifetime() {
    let (_fixture, server, mut opener, mut child) = open_adoption_pages().await;
    // The popup has navigated. Allocate several live realms on each side so
    // overlapping host-local tokens are exercised regardless of their offset.
    let frames = r#"window.localFrames = Array.from({length: 4}, () => {
        const f = document.body.appendChild(document.createElement('iframe'));
        f.contentWindow.calls = 0;
        return f;
    }); true"#;
    evaluate_window_name_probe(&mut opener, 3, frames).await;
    evaluate_window_name_probe(&mut child, 3, frames).await;
    evaluate_window_name_probe(
        &mut opener,
        4,
        r#"window.buttons = localFrames.map(frame => {
            const b = document.createElement('button');
            const fn = frame.contentWindow.Function('this.ran = true; ++calls');
            b.original = fn;
            b.onclick = fn;
            b.addEventListener('click', fn);
            p.document.body.append(b);
            return b;
        }); true"#,
    )
    .await;
    let fire = "buttons.forEach(b => b.dispatchEvent(new Event('click'))); localFrames.map(f => f.contentWindow.calls)";
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 5, fire).await,
        json!([2, 2, 2, 2])
    );
    evaluate_window_name_probe(&mut child, 4, "localFrames.forEach(f => f.remove()); true").await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 6, fire).await,
        json!([4, 4, 4, 4])
    );
    // Removing the actual source frame prevents invocation without changing
    // either the IDL getter or the registrations visible in the destination.
    evaluate_window_name_probe(&mut opener, 7, "localFrames.forEach(f => f.remove()); true").await;
    let getters = evaluate_window_name_probe(
        &mut opener,
        8,
        r#"buttons.map(b => {
            b.ran = false;
            const before = b.onclick === b.original;
            b.dispatchEvent(new Event('click'));
            return before && !b.ran && b.onclick === b.original;
        })"#,
    )
    .await;
    assert_eq!(getters, json!([true, true, true, true]));
    let inspection = send_cdp_command(
        &mut child,
        5,
        "Runtime.evaluate",
        None,
        json!({
            "expression": "Array.from(document.querySelectorAll('button'), b => getEventListeners(b).click?.length ?? 0)",
            "includeCommandLineAPI": true,
            "returnByValue": true
        }),
    )
    .await;
    abort_test_cdp_server(server).await;
    assert_eq!(
        response_by_id(&inspection, 5)["result"]["result"]["value"],
        json!([2, 2, 2, 2])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_adopted_iframe_loads_once_after_native_connection() {
    let (_fixture, server, mut opener, mut child) = open_adoption_pages().await;
    evaluate_window_name_probe(&mut opener, 3, r#"window.adoptedIframeLoaded=false;window.adoptedLoadCount=0;
        window.adoptedLoadEvents=[];
        window.adoptedFrame=document.createElement('iframe');
        adoptedFrame.onload=function(){adoptedLoadCount++;adoptedLoadEvents.push('load');adoptedIframeLoaded=this===adoptedFrame&&this.ownerDocument===p.document};
        p.document.body.append(adoptedFrame);
        adoptedLoadEvents.push('after-insert');
        true"#).await;
    wait_for_value(&mut opener, "adoptedIframeLoaded", json!(true)).await;
    // Cross two tasks on the destination Page before checking for duplicate
    // load delivery. Install the checkpoints in that Page's own evaluation.
    evaluate_window_name_probe(
        &mut child,
        3,
        r#"window.adoptedLoadCheckpoint=false;
        setTimeout(()=>setTimeout(()=>{opener.adoptedLoadEvents.push('checkpoint');adoptedLoadCheckpoint=true},0),0);
        true"#,
    )
    .await;
    wait_for_value(&mut child, "adoptedLoadCheckpoint", json!(true)).await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 4, "[adoptedLoadCount,adoptedLoadEvents]").await,
        json!([1, ["load", "after-insert", "checkpoint"]])
    );
    // Both Pages must see the same registrations after the native handle changes.
    let order = evaluate_window_name_probe(
        &mut opener,
        5,
        r#"(() => {
            const button = document.createElement('button');
            const controller = new AbortController();
            const log = [];
            button.id = 'moved';
            button.addEventListener('click', function first() {
                log.push(this === button ? 'first' : 'wrong receiver');
            }, {once: true});
            button.onclick = function handler() { log.push('handler'); };
            button.addEventListener('click', () => log.push('abortable'), {signal: controller.signal});
            button.addEventListener('click', function last() { log.push('last'); });
            p.document.body.append(button);
            button.dispatchEvent(new Event('click'));
            controller.abort();
            button.onclick = function replacement() { log.push('replacement'); };
            const late = new AbortController();
            button.addEventListener('click', () => log.push('late'), {signal: late.signal});
            button.dispatchEvent(new Event('click'));
            late.abort();
            button.dispatchEvent(new Event('click'));
            return log;
        })()"#,
    )
    .await;
    assert_eq!(
        order,
        json!([
            "first",
            "handler",
            "abortable",
            "last",
            "replacement",
            "last",
            "late",
            "replacement",
            "last"
        ])
    );
    let inspection = send_cdp_command(
        &mut child,
        4,
        "Runtime.evaluate",
        None,
        json!({
            "expression": "getEventListeners(document.getElementById('moved')).click.map(e => e.listener.name)",
            "includeCommandLineAPI": true,
            "returnByValue": true
        }),
    )
    .await;
    assert_eq!(
        response_by_id(&inspection, 4)["result"]["result"]["value"],
        json!(["replacement", "last"])
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_popup_commit_recreates_isolated_worlds_for_all_frontends() {
    let release = Arc::new(tokio::sync::Notify::new());
    let child_response = Arc::clone(&release);
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(move |uri: axum::http::Uri| {
            let child_response = Arc::clone(&child_response);
            async move {
                if uri.path() == "/child" {
                    child_response.notified().await;
                    axum::response::Html("<main>popup document</main>")
                } else {
                    axum::response::Html("<main>opener document</main>")
                }
            }
        })),
        "initial-popup-isolated-worlds",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/opener")).await;
    send_cdp_command(
        &mut browser,
        20,
        "Target.setAutoAttach",
        None,
        json!({"autoAttach":true,"waitForDebuggerOnStart":true,"flatten":true}),
    )
    .await;
    let (child_id, mut child) = open_auxiliary_with_url(
        addr,
        &mut opener,
        "/child",
        "p.marker=73;window.oldArray=p.Array",
    )
    .await;
    send_cdp_command(&mut child, 2, "Runtime.enable", None, json!({})).await;
    let tree = send_cdp_command(&mut child, 3, "Page.getFrameTree", None, json!({})).await;
    let frame_id = response_by_id(&tree, 3)["result"]["frameTree"]["frame"]["id"]
        .as_str()
        .unwrap();
    let world_params = json!({
        "frameId": frame_id,
        "worldName": "popup-utility-world",
        "grantUniveralAccess": true,
    });
    let world = send_cdp_command(
        &mut child,
        4,
        "Page.createIsolatedWorld",
        None,
        world_params.clone(),
    )
    .await;
    let initial_context_id = response_by_id(&world, 4)["result"]["executionContextId"]
        .as_i64()
        .unwrap();
    let initial = send_cdp_command(
        &mut child,
        5,
        "Runtime.evaluate",
        None,
        json!({
            "contextId": initial_context_id,
            "expression": "window.initialUtilityMarker=91;document.URL",
            "returnByValue": true,
        }),
    )
    .await;
    assert_eq!(
        response_by_id(&initial, 5)["result"]["result"]["value"],
        "about:blank"
    );

    let mut peer = connect_dynamic_page(addr, &child_id).await;
    send_cdp_command(&mut peer, 1, "Runtime.enable", None, json!({})).await;
    let peer_world = send_cdp_command(
        &mut peer,
        2,
        "Page.createIsolatedWorld",
        None,
        world_params.clone(),
    )
    .await;
    let peer_context_id = response_by_id(&peer_world, 2)["result"]["executionContextId"]
        .as_i64()
        .unwrap();
    assert_ne!(peer_context_id, initial_context_id);

    assert_eq!(evaluate_window_name_probe(&mut child, 9,
        "document.body.innerHTML='<iframe id=nested></iframe>';void document.querySelector('iframe').contentWindow;true"
    ).await, true);
    let nested_tree = send_cdp_command(&mut child, 10, "Page.getFrameTree", None, json!({})).await;
    let nested_frame_id = response_by_id(&nested_tree, 10)["result"]["frameTree"]["childFrames"][0]
        ["frame"]["id"]
        .as_str()
        .unwrap();
    let nested_world = send_cdp_command(
        &mut child,
        11,
        "Page.createIsolatedWorld",
        None,
        json!({
            "frameId": nested_frame_id, "worldName": "nested-popup-utility",
        }),
    )
    .await;
    let nested_context_id = response_by_id(&nested_world, 11)["result"]["executionContextId"]
        .as_i64()
        .unwrap();

    release.notify_one();
    resume_auxiliary(&mut browser, &child_id).await;
    wait_for_value(&mut child, "document.URL", json!(format!("{base}/child"))).await;
    wait_for_value(&mut child, "document.readyState", json!("complete")).await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 4, "[p.marker,p.Array===oldArray]").await,
        json!([73, true]),
        "retiring utility worlds must preserve the main Window and its intrinsics"
    );

    // A late Runtime frontend must not try to transfer registrations that
    // were destroyed along with the initial Document's inspector agent.
    let mut observer = connect_dynamic_page(addr, &child_id).await;
    let enabled = send_cdp_command(&mut observer, 1, "Runtime.enable", None, json!({})).await;
    assert_eq!(response_by_id(&enabled, 1)["result"], json!({}));
    for frontend in [&mut child, &mut peer, &mut observer] {
        for retired_id in [initial_context_id, peer_context_id, nested_context_id] {
            let retired = send_cdp_command(
                frontend,
                8,
                "Runtime.evaluate",
                None,
                json!({
                    "contextId": retired_id,
                    "expression": "document.URL",
                    "returnByValue": true,
                }),
            )
            .await;
            assert!(
                response_by_id(&retired, 8).get("error").is_some(),
                "the replacement Inspector must reject retired execution context IDs"
            );
        }
        let world = send_cdp_command(
            frontend,
            6,
            "Page.createIsolatedWorld",
            None,
            world_params.clone(),
        )
        .await;
        let context_id = response_by_id(&world, 6)["result"]["executionContextId"]
            .as_i64()
            .unwrap();
        assert_ne!(context_id, initial_context_id);
        assert_ne!(context_id, peer_context_id);
        let evaluated = send_cdp_command(
            frontend,
            7,
            "Runtime.evaluate",
            None,
            json!({
                "contextId": context_id,
                "expression": "[document.URL,document.querySelector('main').textContent,typeof initialUtilityMarker]",
                "returnByValue": true,
            }),
        )
        .await;
        assert_eq!(
            response_by_id(&evaluated, 7)["result"]["result"]["value"],
            json!([format!("{base}/child"), "popup document", "undefined"]),
            "each frontend must evaluate against the committed Document"
        );
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn document_open_preserves_isolated_worlds_across_frontends() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let target_id = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &target_id).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(
        &mut page,
        2,
        "data:text/html,<main>original document</main>",
    )
    .await;
    let mut peer = connect_dynamic_page(addr, &target_id).await;
    let tree = send_cdp_command(&mut page, 3, "Page.getFrameTree", None, json!({})).await;
    let params = json!({
        "frameId": response_by_id(&tree, 3)["result"]["frameTree"]["frame"]["id"],
        "worldName": "document-open-utility",
    });
    let mut context_ids = Vec::new();
    for frontend in [&mut page, &mut peer] {
        send_cdp_command(frontend, 4, "Runtime.enable", None, json!({})).await;
        let world = send_cdp_command(
            frontend,
            5,
            "Page.createIsolatedWorld",
            None,
            params.clone(),
        )
        .await;
        let context_id = response_by_id(&world, 5)["result"]["executionContextId"]
            .as_i64()
            .unwrap();
        context_ids.push(context_id);
        send_cdp_command(
            frontend,
            6,
            "Runtime.evaluate",
            None,
            json!({
                "contextId": context_id,
                "expression": "window.utilityMarker=91;true",
                "returnByValue": true,
            }),
        )
        .await;
    }
    assert_ne!(context_ids[0], context_ids[1]);
    assert_eq!(
        evaluate_window_name_probe(
            &mut page,
            7,
            "document.open();document.write('<main>opened document</main>');document.close();true"
        )
        .await,
        true
    );

    let mut observer = connect_dynamic_page(addr, &target_id).await;
    send_cdp_command(&mut observer, 1, "Runtime.enable", None, json!({})).await;
    for (frontend, context_id) in [&mut page, &mut peer].into_iter().zip(context_ids) {
        let cached = send_cdp_command(
            frontend,
            8,
            "Page.createIsolatedWorld",
            None,
            params.clone(),
        )
        .await;
        assert_eq!(
            response_by_id(&cached, 8)["result"]["executionContextId"],
            context_id
        );
        let evaluated = send_cdp_command(
            frontend,
            9,
            "Runtime.evaluate",
            None,
            json!({
                "contextId": context_id,
                "expression": "[utilityMarker,document.querySelector('main').textContent]",
                "returnByValue": true,
            }),
        )
        .await;
        assert_eq!(
            response_by_id(&evaluated, 9)["result"]["result"]["value"],
            json!([91, "opened document"])
        );
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_same_origin_popup_commit_rebinds_xml_and_text_parsers() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            let (content_type, body) = match uri.path() {
                "/text" => ("text/plain", "plain <node>"),
                "/xml" => ("application/xml", "<root>xml</root>"),
                _ => ("text/html", "<p>parent</p>"),
            };
            ([("content-type", content_type)], body)
        })),
        "initial-popup-parser-modes",
    );
    let base = format!("http://{fixture_addr}");
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{base}/parent")).await;
    for (index, (path, content_type, root_name, text)) in [
        ("/text", "text/plain", "html", "plain <node>"),
        ("/xml", "application/xml", "root", "xml"),
    ]
    .into_iter()
    .enumerate()
    {
        let (child_id, mut child) = open_auxiliary_with_url(
            addr,
            &mut opener,
            path,
            "p.marker=73;window.oldDocument=p.document;window.oldArray=p.Array;",
        )
        .await;
        wait_for_value(&mut child, "document.URL", json!(format!("{base}{path}"))).await;
        wait_for_value(&mut child, "document.readyState", json!("complete")).await;
        assert_eq!(
            evaluate_window_name_probe(
                &mut opener,
                10 + index as u64,
                r#"[p.marker, p.Array===oldArray, p.document!==oldDocument,
                    p.document.contentType, p.document.documentElement.localName,
                    (p.document.body||p.document.documentElement).textContent]"#,
            )
            .await,
            json!([73, true, true, content_type, root_name, text]),
            "the response parser must target the new {content_type} Document"
        );
        send_cdp_command(
            &mut browser,
            10 + index as u64,
            "Target.closeTarget",
            None,
            json!({"targetId":child_id}),
        )
        .await;
        wait_for_target_list(addr, "parser-mode popup removed", |targets| {
            !targets.iter().any(|target| target["id"] == child_id)
        })
        .await;
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_child_xhr_context_retires_when_the_popup_document_navigates() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|| async {
            axum::response::Html("<!doctype html><p>loaded</p>")
        })),
        "auxiliary-child-xhr-retirement",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(
        &mut opener,
        2,
        &format!("http://{fixture_addr}/parent"),
    )
    .await;
    let (_, mut child) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("http://{fixture_addr}/popup"))
        .await;
    assert_eq!(
        evaluate_window_name_probe(
            &mut opener,
            3,
            r#"(()=>{
        const frame=document.createElement('iframe');p.document.body.append(frame);
        window.childClient=new frame.contentWindow.XMLHttpRequest;
        childClient.open('GET','active');return childClient.readyState;
    })()"#
        )
        .await,
        json!(1)
    );
    navigate_dynamic_page_and_wait_for_load(&mut child, 3, &format!("http://{fixture_addr}/next"))
        .await;
    assert_eq!(evaluate_window_name_probe(&mut opener, 4,
        "(()=>{try{childClient.open('GET','inactive');return 'allowed'}catch(error){return error.name}})()"
    ).await, json!("InvalidStateError"));
    abort_test_cdp_server(server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_window_location_uses_source_base_and_referrer() {
    let requests = Arc::new(parking_lot::Mutex::new(Vec::<(String, String)>::new()));
    let captured = Arc::clone(&requests);
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(
            move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
                let captured = Arc::clone(&captured);
                async move {
                    captured.lock().push((
                        uri.path().to_owned(),
                        headers
                            .get("referer")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or("")
                            .to_owned(),
                    ));
                    axum::response::Html("<p>page</p>")
                }
            },
        )),
        "review-popup-source-environment",
    );
    let source = format!("http://{fixture_addr}");
    let target = format!("http://localhost:{}", fixture_addr.port());
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{source}/source/start"))
        .await;
    let (_, mut child) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("{target}/target/start")).await;
    evaluate_window_name_probe(&mut opener, 3, "p.location.href='next';true").await;
    recv_until_match(&mut child, |message| {
        message["method"] == "Page.loadEventFired"
    })
    .await;
    let actual_url = evaluate_window_name_probe(&mut child, 4, "location.href").await;
    let request = requests
        .lock()
        .iter()
        .find(|(path, _)| path.ends_with("/next"))
        .cloned()
        .unwrap();
    abort_test_cdp_server(server).await;
    assert_eq!(
        (actual_url, request),
        (
            json!(format!("{source}/source/next")),
            ("/source/next".to_owned(), format!("{source}/source/start"))
        ),
        "Location navigation must preserve the entry base URL and incumbent outgoing referrer"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_window_blank_location_inherits_source_environment() {
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        Router::new().fallback(get(|uri: axum::http::Uri| async move {
            (
                [(
                    "content-security-policy",
                    if uri.path().starts_with("/target/") {
                        "sandbox allow-scripts"
                    } else {
                        ""
                    },
                )],
                axum::response::Html("<p>page</p>"),
            )
        })),
        "review-popup-blank-environment",
    );
    let source = format!("http://{fixture_addr}");
    let target = format!("http://localhost:{}", fixture_addr.port());
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    send_cdp_command(&mut opener, 1, "Page.enable", None, json!({})).await;
    navigate_dynamic_page_and_wait_for_load(&mut opener, 2, &format!("{source}/source/start"))
        .await;
    let (_, mut child) = open_auxiliary(addr, &mut opener, "").await;
    navigate_dynamic_page_and_wait_for_load(&mut child, 2, &format!("{target}/target/start")).await;
    evaluate_window_name_probe(&mut opener, 3, "p.location.href='about:blank';true").await;
    recv_until_match(&mut child, |message| {
        message["method"] == "Page.loadEventFired"
    })
    .await;
    let facts = evaluate_window_name_probe(&mut child, 4, "[origin, document.baseURI]").await;
    let access = evaluate_window_name_probe(
        &mut opener,
        4,
        "(()=>{try{return p.document.URL}catch(error){return error.name}})()",
    )
    .await;
    abort_test_cdp_server(server).await;
    assert_eq!(
        (facts, access),
        (
            json!([source, format!("{source}/source/start")]),
            json!("about:blank")
        ),
        "a referenced about:blank navigation inherits its source rather than target environment"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_initial_document_adoption_keeps_its_history_entry() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(
        discover_browser_websocket_url(addr)
            .await
            .expect("discover browser endpoint"),
    )
    .await
    .unwrap();
    let opener_id = create_dynamic_target(&mut browser, 1).await;
    let mut opener = connect_dynamic_page(addr, &opener_id).await;
    let (_, _child) = open_auxiliary(
        addr,
        &mut opener,
        "window.initialHistoryLength=p.history.length",
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut opener, 2, "[initialHistoryLength,p.history.length]",)
            .await,
        json!([1, 1]),
    );
    abort_test_cdp_server(server).await;
}
