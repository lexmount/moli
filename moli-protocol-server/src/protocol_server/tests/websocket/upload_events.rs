use super::*;
use tokio_tungstenite::{connect_async_with_config, tungstenite::protocol::WebSocketConfig};

/// The largest upload that is sent with entries. In JSON, each of its zero bytes
/// becomes `\u0000`, the longest form that a byte can take.
const UPLOAD_BYTES: usize = 4 * 1024 * 1024;

#[tokio::test]
async fn websocket_network_and_fetch_events_of_a_large_upload_fit_in_the_writer() {
    let (cdp_addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let config = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (mut socket, _) = connect_async_with_config(&endpoint, Some(config), false)
        .await
        .unwrap();
    let context = cdp_create_browser_context(&mut socket, 1).await;
    let target = cdp_create_attached_target(&mut socket, 2, &context).await;
    let session = Some(target.session_id.as_str());
    send_cdp_command(&mut socket, 4, "Network.enable", session, json!({})).await;
    send_cdp_command(&mut socket, 5, "Fetch.enable", session, json!({})).await;

    let expression = format!(
        "void fetch('http://upload.test/', {{ \
           method: 'POST', mode: 'no-cors', body: '\\0'.repeat({UPLOAD_BYTES}) \
         }}).catch(() => {{}})"
    );
    send_cdp_command_without_wait(
        &mut socket,
        6,
        "Runtime.evaluate",
        session,
        json!({ "expression": expression }),
    )
    .await;
    // Nothing is read meanwhile, so that both events can pile up in the writer.
    sleep(Duration::from_secs(1)).await;

    let mut announced = None;
    let mut paused = None;
    while announced.is_none() || paused.is_none() {
        let message = tokio::time::timeout(Duration::from_secs(30), recv_ws_json(&mut socket))
            .await
            .expect("both events of the upload");
        match message["method"].as_str() {
            Some("Network.requestWillBeSent") => announced = Some(message),
            Some("Fetch.requestPaused") => paused = Some(message),
            _ => {}
        }
    }
    let mut waiting_bytes = 0;
    for event in [announced.unwrap(), paused.unwrap()] {
        let request = &event["params"]["request"];
        let entry = request["postDataEntries"][0]["bytes"]
            .as_str()
            .expect("the upload as an entry");
        assert!(BASE64_STANDARD.decode(entry).unwrap() == vec![0; UPLOAD_BYTES]);
        assert_eq!(
            request["postData"].as_str().map(str::len),
            Some(UPLOAD_BYTES)
        );
        waiting_bytes += event.to_string().len();
    }
    assert!(waiting_bytes > 58 * 1024 * 1024, "{waiting_bytes}");

    let answer = send_cdp_command(&mut socket, 7, "Browser.getVersion", None, json!({})).await;
    assert!(answer.last().unwrap()["result"].is_object());

    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn network_omits_blob_uploads_while_fetch_keeps_the_bytes() {
    let (cdp_addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut socket, 1).await;
    let target = cdp_create_attached_target(&mut socket, 2, &context).await;
    let session = Some(target.session_id.as_str());
    send_cdp_command(&mut socket, 4, "Network.enable", session, json!({})).await;
    send_cdp_command(&mut socket, 5, "Fetch.enable", session, json!({})).await;

    let expression = r#"
        (() => {
            const bytes = new Uint8Array([0, 255, 65]);
            const blob = new Blob([bytes]);
            const form = new FormData();
            form.append("text", "value");
            const upload = (name, body, headers) => {
                const request = new Request("http://upload.test/" + name,
                    {method: "POST", mode: "no-cors", body, headers});
                fetch(request.clone()).catch(() => {});
            };
            upload("bytes", bytes, {"Content-Type": "multipart/form-data"});
            upload("text-form", form);
            upload("blob", blob);
            upload("empty-blob", new Blob([]));
            form.append("upload", blob, "test.bin");
            upload("file-form", form);
        })()
    "#;
    send_cdp_command_without_wait(
        &mut socket,
        6,
        "Runtime.evaluate",
        session,
        json!({"expression": expression}),
    )
    .await;
    let mut seen = std::collections::HashSet::new();
    while seen.len() < 10 {
        let event = tokio::time::timeout(Duration::from_secs(10), recv_ws_json(&mut socket))
            .await
            .expect("upload events");
        let network = match event["method"].as_str() {
            Some("Network.requestWillBeSent") => true,
            Some("Fetch.requestPaused") => false,
            _ => continue,
        };
        let request = &event["params"]["request"];
        let name = request["url"]
            .as_str()
            .unwrap()
            .strip_prefix("http://upload.test/")
            .unwrap();
        assert!(seen.insert((name.to_owned(), network)));
        assert_eq!(request["hasPostData"], true, "{event}");
        if network && matches!(name, "blob" | "empty-blob" | "file-form") {
            assert!(request.get("postData").is_none(), "{event}");
            assert!(request.get("postDataEntries").is_none(), "{event}");
        } else {
            assert_eq!(
                request.get("postData").is_some(),
                name != "empty-blob",
                "{event}"
            );
            let encoded = request["postDataEntries"][0]["bytes"].as_str().unwrap();
            let bytes = BASE64_STANDARD.decode(encoded).unwrap();
            match name {
                "empty-blob" => assert!(bytes.is_empty()),
                "blob" | "bytes" => assert_eq!(bytes, [0, 255, 65]),
                "text-form" => assert!(bytes.windows(5).any(|part| part == b"value")),
                "file-form" => assert!(bytes.windows(3).any(|part| part == [0, 255, 65])),
                _ => panic!("unexpected upload: {name}"),
            }
        }
    }
    abort_test_cdp_server(server).await;
}
