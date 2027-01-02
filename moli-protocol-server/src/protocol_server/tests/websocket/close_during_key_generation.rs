use super::*;

const LONG_KEY_GENERATION: &str = r#"
    crypto.subtle.generateKey({
        name: "RSASSA-PKCS1-v1_5",
        modulusLength: 16384,
        publicExponent: new Uint8Array([1, 0, 1]),
        hash: "SHA-256",
    }, true, ["sign", "verify"]);
    "started"
"#;

/// Far below the time that keys of this size need.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn websocket_closing_a_page_does_not_wait_for_its_key_generation() {
    let (fixture_addr, _fixture_server) = spawn_dedicated_fixture_server(
        Router::new().route(
            "/",
            get(|| async { axum::response::Html("<!doctype html>") }),
        ),
        "close-during-key-generation",
    );
    let (addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(addr).await.unwrap();
    let (mut client, _) = connect_async(&endpoint).await.unwrap();
    let closed_context = cdp_create_browser_context(&mut client, 1).await;
    let closed = cdp_create_attached_target(&mut client, 2, &closed_context).await;
    let peer_context = cdp_create_browser_context(&mut client, 4).await;
    let peer = cdp_create_attached_target(&mut client, 5, &peer_context).await;

    // WebCrypto needs a secure context, which a loopback address is.
    cdp_navigate_and_wait_for_load(
        &mut client,
        7,
        &closed.session_id,
        &format!("http://{fixture_addr}/"),
    )
    .await;
    // One key can be found early, a set of them hardly.
    for id in 8..12 {
        let state =
            cdp_runtime_evaluate_string(&mut client, &closed.session_id, id, LONG_KEY_GENERATION)
                .await;
        assert_eq!(state, "started");
    }

    tokio::time::timeout(CLOSE_TIMEOUT, async {
        send_cdp_command(
            &mut client,
            12,
            "Target.closeTarget",
            None,
            json!({"targetId": closed.target_id}),
        )
        .await;
        cdp_runtime_evaluate_string(&mut client, &peer.session_id, 13, "'still here'").await
    })
    .await
    .expect("the close and the other page must not wait for the keys");

    abort_test_cdp_server(server).await;
}
