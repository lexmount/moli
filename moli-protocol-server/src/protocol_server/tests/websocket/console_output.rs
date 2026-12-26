use super::*;

#[tokio::test]
async fn websocket_many_console_messages_do_not_stall_another_page() {
    let (addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(addr).await.unwrap();
    let (mut client, _) = connect_async(&endpoint).await.unwrap();
    let noisy_context = cdp_create_browser_context(&mut client, 1).await;
    let noisy = cdp_create_attached_target(&mut client, 2, &noisy_context).await;
    let peer_context = cdp_create_browser_context(&mut client, 4).await;
    let peer = cdp_create_attached_target(&mut client, 5, &peer_context).await;

    // Keep logging until the peer replies. The timeout only bounds the test;
    // observation of the peer response between two batches proves progress.
    send_cdp_command(
        &mut client,
        7,
        "Runtime.enable",
        Some(&noisy.session_id),
        json!({}),
    )
    .await;
    let script = r#"
        new Promise(resolve => {
            let n = 0;
            function batch() {
                for (let i = 0; i < 100; ++i) console.log(n++);
                if (globalThis.peerAnswered && n >= 5000) resolve(n);
                else setTimeout(batch, 4);
            }
            batch();
        })
    "#;
    send_cdp_command_without_wait(
        &mut client,
        8,
        "Runtime.evaluate",
        Some(&noisy.session_id),
        json!({"expression":script, "awaitPromise":true, "returnByValue":true}),
    )
    .await;

    timeout(Duration::from_secs(15), async {
        let mut received = 0u64;
        let mut at_reply = None;
        let mut released = false;
        let mut complete = false;
        while !complete || !released {
            let message = recv_ws_json(&mut client).await;
            if message["method"] == "Runtime.consoleAPICalled" {
                assert_eq!(message["sessionId"], noisy.session_id);
                received += 1;
                if received == 100 {
                    send_cdp_command_without_wait(
                        &mut client,
                        9,
                        "Runtime.evaluate",
                        Some(&peer.session_id),
                        json!({"expression":"'still here'"}),
                    )
                    .await;
                }
            } else if message["id"] == 9 {
                assert_eq!(message["sessionId"], peer.session_id);
                assert_eq!(message["result"]["result"]["value"], "still here");
                at_reply = Some(received);
                send_cdp_command_without_wait(
                    &mut client,
                    10,
                    "Runtime.evaluate",
                    Some(&noisy.session_id),
                    json!({"expression":"globalThis.peerAnswered = true"}),
                )
                .await;
            } else if message["id"] == 10 {
                assert_eq!(message["result"]["result"]["value"], true);
                released = true;
            } else if message["id"] == 8 {
                assert_eq!(message["result"]["result"]["value"], received);
                assert!(received >= 5000 && at_reply.is_some_and(|n| n < received));
                complete = true;
            }
        }
    })
    .await
    .expect("the peer must respond while the other page is logging");
    abort_test_cdp_server(server).await;
}

fn console_texts(messages: &[serde_json::Value], session: &str) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m["method"] == "Console.messageAdded" && m["sessionId"] == session)
        .map(|m| m["params"]["message"]["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn websocket_live_console_keeps_repeated_messages_in_order() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut client, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut client, 1).await;
    let target = cdp_create_attached_target(&mut client, 2, &context).await;
    let session = Some(target.session_id.as_str());
    send_cdp_command(&mut client, 4, "Console.enable", session, json!({})).await;
    send_cdp_command(&mut client, 5, "Log.enable", session, json!({})).await;
    let messages = send_cdp_command(&mut client, 6, "Runtime.evaluate", session,
        json!({"expression":"console.log('first'); console.warn('same'); console.warn('same'); console.log('last')"})).await;
    assert_eq!(
        console_texts(&messages, &target.session_id),
        ["first", "same", "same", "last"]
    );
    assert!(
        messages
            .iter()
            .all(|message| message["method"] != "Log.entryAdded")
    );
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_late_console_enable_replays_only_to_the_new_session() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut client, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut client, 1).await;
    let first = cdp_create_attached_target(&mut client, 2, &context).await;
    let session = Some(first.session_id.as_str());
    send_cdp_command(&mut client, 4, "Console.enable", session, json!({})).await;
    let live = send_cdp_command(
        &mut client,
        5,
        "Runtime.evaluate",
        session,
        json!({"expression":"console.log('one'); console.log('two')"}),
    )
    .await;
    assert_eq!(console_texts(&live, &first.session_id), ["one", "two"]);

    let attach = send_cdp_command(
        &mut client,
        6,
        "Target.attachToTarget",
        None,
        json!({"targetId":first.target_id, "flatten":true}),
    )
    .await;
    let late = attach.last().unwrap()["result"]["sessionId"]
        .as_str()
        .unwrap();
    let replay = send_cdp_command(&mut client, 7, "Console.enable", Some(late), json!({})).await;
    assert_eq!(console_texts(&replay, late), ["one", "two"]);
    assert!(console_texts(&replay, &first.session_id).is_empty());
    let again = send_cdp_command(&mut client, 8, "Console.enable", Some(late), json!({})).await;
    assert!(console_texts(&again, late).is_empty());
    let next = send_cdp_command(
        &mut client,
        9,
        "Runtime.evaluate",
        session,
        json!({"expression":"console.log('three')"}),
    )
    .await;
    assert_eq!(console_texts(&next, &first.session_id), ["three"]);
    assert_eq!(console_texts(&next, late), ["three"]);
    abort_test_cdp_server(server).await;
}
