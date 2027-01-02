use super::*;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_http_error_before_first_byte_commits_an_error_document() {
    for intercepted in [false, true] {
        check_http_error_before_body(intercepted, false).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_loading_before_first_http_error_byte_keeps_the_committed_document() {
    for intercepted in [false, true] {
        check_http_error_before_body(intercepted, true).await;
    }
}

async fn check_http_error_before_body(intercepted: bool, stop: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/broken", listener.local_addr().unwrap());
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut browser, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let target = create_dynamic_target(&mut browser, 1).await;
    let mut page = connect_dynamic_page(addr, &target).await;
    send_cdp_command(&mut page, 1, "Page.enable", None, json!({})).await;
    send_cdp_command(&mut page, 2, "Network.enable", None, json!({})).await;
    let initial = "data:text/html,<title>initial</title><script>window.marker=42</script>";
    navigate_dynamic_page_and_wait_for_load(&mut page, 3, initial).await;
    if intercepted {
        send_cdp_command(&mut page, 4, "Fetch.enable", None, json!({
            "patterns": [{"urlPattern": url, "resourceType": "Document", "requestStage": "Response"}]
        })).await;
    }
    send_cdp_command_without_wait(&mut page, 5, "Page.navigate", None, json!({"url": url})).await;

    // Hold the TCP connection open until the final head is observable. The
    // browser must not treat a pending body as a completed empty response.
    let (mut stream, _) = timeout(Duration::from_secs(10), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut request = BufReader::new(&mut stream).lines();
    while !request.next_line().await.unwrap().unwrap().is_empty() {}
    let (head, status) = if intercepted {
        (
            "200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked",
            500,
        )
    } else {
        (
            "404 Not Found\r\nContent-Type: image/svg+xml\r\nContent-Length: 32",
            404,
        )
    };
    stream
        .write_all(format!("HTTP/1.1 {head}\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut events = Vec::new();
    if intercepted {
        events =
            recv_until_match(&mut page, |event| event["method"] == "Fetch.requestPaused").await;
        let pause = &events.last().unwrap()["params"];
        assert_eq!(pause["responseStatusCode"], 200);
        send_cdp_command_without_wait(
            &mut page,
            6,
            "Fetch.continueResponse",
            None,
            json!({
                "requestId": pause["requestId"], "responseCode": status,
                "responsePhrase": "Internal Server Error",
                "responseHeaders": [{"name": "Content-Type", "value": "text/html"}]
            }),
        )
        .await;
    }
    events.extend(
        recv_until_match(&mut page, |event| {
            event["method"] == "Network.responseReceived"
                && event["params"]["response"]["url"] == url
        })
        .await,
    );
    let response = &events.last().unwrap()["params"];
    assert_eq!(response["response"]["status"], status);
    let request_id = response["requestId"].as_str().unwrap().to_owned();
    assert!(!events.iter().any(|event| event["id"] == 5), "{events:?}");
    if stop {
        send_cdp_command_without_wait(&mut page, 7, "Page.stopLoading", None, json!({})).await;
    } else {
        stream.shutdown().await.unwrap();
    }
    let mut replied = false;
    let mut settled = false;
    events.extend(
        recv_until_match(&mut page, |event| {
            replied |= event["id"] == 5;
            settled |= if stop {
                event["id"] == 7
            } else {
                event["method"] == "Page.lifecycleEvent"
                    && event["params"]["loaderId"] == request_id
                    && event["params"]["name"] == "load"
            };
            replied && settled
        })
        .await,
    );
    drop(stream);
    events.extend(send_cdp_command(&mut page, 8, "Page.getFrameTree", None, json!({})).await);
    let result = &response_by_id(&events, 5)["result"];
    let frame = &response_by_id(&events, 8)["result"]["frameTree"]["frame"];
    let error = if stop {
        "net::ERR_ABORTED"
    } else {
        "net::ERR_HTTP_RESPONSE_CODE_FAILURE"
    };
    assert_eq!(result["errorText"], error, "{events:?}");
    let network = |method: &str| {
        events
            .iter()
            .filter(|event| event["method"] == method && event["params"]["requestId"] == request_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(network("Network.responseReceived").len(), 1);
    let failed = network("Network.loadingFailed");
    assert_eq!(failed.len(), 1, "{events:?}");
    assert_eq!(failed[0]["params"]["errorText"], error);
    assert_eq!(failed[0]["params"]["canceled"], stop);
    // Only a generated error document has its own successful completion.
    assert_eq!(network("Network.loadingFinished").len(), usize::from(!stop));
    if intercepted {
        assert_eq!(response_by_id(&events, 6)["result"], json!({}));
    }
    if stop {
        assert_eq!(response_by_id(&events, 7)["result"], json!({}));
        assert!(
            !events
                .iter()
                .any(|event| event["method"] == "Page.frameNavigated")
        );
        assert_eq!(
            evaluate_window_name_probe(&mut page, 9, "window.marker").await,
            42
        );
    } else {
        assert_eq!(frame["url"], "chrome-error://chromewebdata/");
        assert_eq!(frame["unreachableUrl"], url);
        assert_eq!(frame["loaderId"], request_id);
        assert_eq!(result["loaderId"], request_id);
    }
    navigate_dynamic_page_and_wait_for_load(
        &mut page,
        10,
        "data:text/html,<title>recovered</title>",
    )
    .await;
    assert_eq!(
        evaluate_window_name_probe(&mut page, 11, "document.title").await,
        "recovered"
    );
    abort_test_cdp_server(server).await;
}
