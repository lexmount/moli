use super::*;

#[tokio::test(flavor = "current_thread")]
async fn parallel_blob_videos_keep_the_target_and_network_events_alive() {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut browser, 1).await;
    let target = cdp_create_attached_target(&mut browser, 2, &context).await;
    let session = Some(target.session_id.as_str());
    let enabled = send_cdp_command(
        &mut browser,
        4,
        "Network.enable",
        session,
        json!({"maxResourceBufferSize": 3}),
    )
    .await;
    assert_eq!(response_by_id(&enabled, 4)["result"], json!({}));

    // One JS turn publishes more than the renderer's 48 MiB observation
    // budget if every binding carries its entire response into the journal.
    let expression = r#"(() => {
        const large = new Blob([new Uint8Array(13 * 1024 * 1024)], {type: 'video/mp4'});
        const small = new Blob([new Uint8Array([0, 1, 255])], {type: 'video/webm'});
        return [large, large, large, large, small].map(blob => {
            const video = document.createElement('video');
            video.muted = true;
            video.src = URL.createObjectURL(blob);
            document.body.appendChild(video);
            return video.src;
        });
    })()"#;
    let messages = send_cdp_command(
        &mut browser,
        5,
        "Runtime.evaluate",
        session,
        json!({"expression": expression, "returnByValue": true}),
    )
    .await;
    let urls = response_by_id(&messages, 5)["result"]["result"]["value"]
        .as_array()
        .expect("binding the videos should return their URLs");
    assert_eq!(urls.len(), 5);
    for (index, url) in urls.iter().enumerate() {
        let response = messages
            .iter()
            .find(|msg| {
                msg["method"] == "Network.responseReceived"
                    && msg["params"]["response"]["url"] == *url
            })
            .expect("each URL should have a response");
        let request_id = &response["params"]["requestId"];
        let finished = messages
            .iter()
            .find(|msg| {
                msg["method"] == "Network.loadingFinished"
                    && msg["params"]["requestId"] == *request_id
            })
            .expect("each response should finish");
        let size = if index == 4 { 3 } else { 13 * 1024 * 1024 };
        assert_eq!(finished["params"]["encodedDataLength"], size);
        let id = 6 + index as u64;
        let body = send_cdp_command(
            &mut browser,
            id,
            "Network.getResponseBody",
            session,
            json!({"requestId": request_id}),
        )
        .await;
        let reply = response_by_id(&body, id);
        if index == 4 {
            assert_eq!(
                reply["result"],
                json!({"base64Encoded": true, "body": "AAH/"})
            );
        } else {
            assert_eq!(
                reply["error"]["message"],
                "Request content was evicted from inspector cache"
            );
        }
    }
    let alive = send_cdp_command(
        &mut browser,
        11,
        "Runtime.evaluate",
        session,
        json!({"expression": "1+1"}),
    )
    .await;
    assert_eq!(response_by_id(&alive, 11)["result"]["result"]["value"], 2);
    browser.close(None).await.unwrap();
    abort_test_cdp_server(server).await;
}
