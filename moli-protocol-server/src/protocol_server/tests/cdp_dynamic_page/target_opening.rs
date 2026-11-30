use super::*;

#[tokio::test]
async fn websocket_auto_attach_wait_allows_peer_and_policy_disable_before_renderer_release() {
    use std::sync::Arc;
    use tokio::sync::Notify;
    struct ReleaseOnDrop(Arc<Notify>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    for disable_while_held in [false, true] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let witness = Arc::clone(&entered);
        let held = Arc::clone(&release);
        let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
            axum::Router::new()
                .route(
                    "/",
                    axum::routing::get(|| async {
                        axum::response::Html("<title>Auto attach wait</title>")
                    }),
                )
                .route(
                    "/held",
                    axum::routing::get(move || {
                        let witness = Arc::clone(&witness);
                        let held = Arc::clone(&held);
                        async move {
                            witness.notify_one();
                            held.notified().await;
                            "released"
                        }
                    }),
                ),
            "auto-attach-owned-wait",
        );
        let release = ReleaseOnDrop(release);
        let (addr, server) = spawn_test_protocol_server().await;
        let (mut browser, _) = connect_async(
            discover_browser_websocket_url(addr)
                .await
                .expect("discover browser endpoint"),
        )
        .await
        .unwrap();
        let target_id = create_dynamic_target(&mut browser, 1).await;
        let owner = send_cdp_command(
            &mut browser,
            2,
            "Target.attachToBrowserTarget",
            None,
            json!({}),
        )
        .await;
        let owner = response_by_id(&owner, 2)["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut page = connect_dynamic_page(addr, &target_id).await;
        send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
        navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture_addr}/"))
            .await;
        send_cdp_command_without_wait(&mut page, 3, "Runtime.evaluate", None, json!({
            "expression":"const held = new XMLHttpRequest(); held.open('GET', '/held', false); held.send(); 'released'",
            "returnByValue":true,
        })).await;
        timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("the renderer is explicitly held");
        send_cdp_command_without_wait(
            &mut browser,
            10,
            "Target.setAutoAttach",
            Some(&owner),
            json!({
                "autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true,
                "filter":[{"type":"page"},{"exclude":true}],
            }),
        )
        .await;
        send_cdp_command_without_wait(&mut browser, 11, "Browser.getVersion", None, json!({}))
            .await;
        let mut saw_enable = false;
        let mut saw_peer = false;
        let enabled = timeout(
            Duration::from_secs(5),
            recv_until_match(&mut browser, |message| {
                saw_enable |= message["id"] == 10;
                saw_peer |= message["id"] == 11;
                saw_enable && saw_peer
            }),
        )
        .await
        .expect("Browser auto-attach and metadata complete while Renderer Main is held");
        assert!(
            response_by_id(&enabled, 11)["result"].is_object(),
            "{enabled:?}"
        );
        assert_eq!(response_by_id(&enabled, 10)["result"], json!({}));
        let attached = enabled
            .iter()
            .position(|message| {
                message["method"] == "Target.attachedToTarget"
                    && message["params"]["targetInfo"]["targetId"] == target_id
            })
            .unwrap();
        assert!(
            attached
                < enabled
                    .iter()
                    .position(|message| message["id"] == 10)
                    .unwrap()
        );
        if disable_while_held {
            let disabled = timeout(
                Duration::from_secs(5),
                send_cdp_command(
                    &mut browser,
                    12,
                    "Target.setAutoAttach",
                    Some(&owner),
                    json!({
                        "autoAttach":false,"waitForDebuggerOnStart":false,"flatten":true,
                    }),
                ),
            )
            .await
            .expect("Browser withdrawal does not wait for Renderer Main");
            assert_eq!(response_by_id(&disabled, 12)["result"], json!({}));
            let session = &enabled[attached]["params"]["sessionId"];
            assert!(
                disabled
                    .iter()
                    .any(|message| message["method"] == "Target.detachedFromTarget"
                        && message["params"]["sessionId"] == *session),
                "{disabled:?}"
            );
        }
        drop(release);
        let evaluated = recv_until_id(&mut page, 3).await;
        assert_eq!(
            response_by_id(&evaluated, 3)["result"]["result"]["value"],
            json!("released")
        );
        page.close(None).await.unwrap();
        browser.close(None).await.unwrap();
        server.abort();
    }
}

#[tokio::test]
async fn websocket_attachment_wait_allows_peer_metadata_before_renderer_release() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct ReleaseOnDrop(Arc<Notify>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let witness = Arc::clone(&entered);
    let held = Arc::clone(&release);
    let (fixture_addr, _fixture) = spawn_dedicated_fixture_server(
        axum::Router::new()
            .route(
                "/",
                axum::routing::get(|| async { axum::response::Html("<title>Attach wait</title>") }),
            )
            .route(
                "/held",
                axum::routing::get(move || {
                    let witness = Arc::clone(&witness);
                    let held = Arc::clone(&held);
                    async move {
                        witness.notify_one();
                        held.notified().await;
                        "released"
                    }
                }),
            ),
        "target-attachment-wait",
    );
    let release = ReleaseOnDrop(release);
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
    navigate_dynamic_page_and_wait_for_load(&mut page, 2, &format!("http://{fixture_addr}/")).await;
    send_cdp_command_without_wait(&mut page, 3, "Runtime.evaluate", None, json!({
        "expression": "const held = new XMLHttpRequest(); held.open('GET', '/held', false); held.send(); 'released'",
        "returnByValue": true,
    })).await;
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the original renderer is held");
    send_cdp_command_without_wait(
        &mut browser,
        10,
        "Target.attachToTarget",
        None,
        json!({
            "targetId": target_id, "flatten": true,
        }),
    )
    .await;
    let peer = timeout(
        Duration::from_secs(5),
        send_cdp_command(&mut browser, 11, "Browser.getVersion", None, json!({})),
    )
    .await;
    // This explicit release follows the peer observation, including its error
    // path. The HTTP fixture has no timeout that could make progress by itself.
    drop(release);
    let attached =
        peer.expect("Browser attachment and metadata complete while Renderer Main is held");
    assert!(
        response_by_id(&attached, 11)["result"].is_object(),
        "{attached:?}"
    );
    assert!(response_by_id(&attached, 10)["result"]["sessionId"].is_string());
    let response = attached
        .iter()
        .position(|message| message["id"] == 10)
        .unwrap();
    let session = attached[response]["result"]["sessionId"].as_str().unwrap();
    let event = attached
        .iter()
        .position(|message| {
            message["method"] == "Target.attachedToTarget"
                && message["params"]["sessionId"] == session
        })
        .unwrap();
    assert!(event < response, "{attached:?}");
    let evaluated = recv_until_id(&mut page, 3).await;
    assert_eq!(
        response_by_id(&evaluated, 3)["result"]["result"]["value"],
        json!("released")
    );
    page.close(None).await.unwrap();
    browser.close(None).await.unwrap();
    server.abort();
}
