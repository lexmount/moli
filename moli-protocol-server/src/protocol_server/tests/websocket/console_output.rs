use super::*;

const WRITE_MANY_MESSAGES: &str = r#"
    for (let i = 0; i < 5000; i++) console.log("message", i);
    "written"
"#;

/// The time must grow with the number of messages, not with its square.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn websocket_many_console_messages_do_not_stall_another_page() {
    let (addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(addr).await.unwrap();
    let (mut client, _) = connect_async(&endpoint).await.unwrap();
    let noisy_context = cdp_create_browser_context(&mut client, 1).await;
    let noisy = cdp_create_attached_target(&mut client, 2, &noisy_context).await;
    let peer_context = cdp_create_browser_context(&mut client, 4).await;
    let peer = cdp_create_attached_target(&mut client, 5, &peer_context).await;

    let answers = tokio::time::timeout(ANSWER_TIMEOUT, async {
        let noisy_answer =
            cdp_runtime_evaluate_string(&mut client, &noisy.session_id, 7, WRITE_MANY_MESSAGES)
                .await;
        let peer_answer =
            cdp_runtime_evaluate_string(&mut client, &peer.session_id, 8, "'still here'").await;
        (noisy_answer, peer_answer)
    })
    .await
    .expect("the console messages of one page must not hold up the protocol");

    assert_eq!(answers, ("written".to_owned(), "still here".to_owned()));
    abort_test_cdp_server(server).await;
}
