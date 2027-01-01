use super::*;
use tokio_tungstenite::{connect_async_with_config, tungstenite::protocol::WebSocketConfig};

#[tokio::test]
async fn large_uploads_reach_network_and_fetch_in_full() {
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

    // Each zero byte expands to six bytes in the JSON string. At 16 MiB,
    // each event exceeds 64 MiB and the pair occupies about 235 MiB.
    for (id, mib) in [(6, 8), (8, 16)] {
        let size = mib * 1024 * 1024;
        let expression = format!(
            "void fetch('http://upload.test/{mib}', {{ \
               method: 'POST', mode: 'no-cors', body: new Uint8Array({size}) \
             }}).catch(() => {{}})"
        );
        send_cdp_command_without_wait(
            &mut socket,
            id,
            "Runtime.evaluate",
            session,
            json!({ "expression": expression }),
        )
        .await;

        let mut announced = false;
        let mut paused = None;
        while !announced || paused.is_none() {
            let event = tokio::time::timeout(Duration::from_secs(30), recv_ws_json(&mut socket))
                .await
                .expect("both upload events");
            match event["method"].as_str() {
                Some("Network.requestWillBeSent") => announced = true,
                Some("Fetch.requestPaused") => paused = Some(event["params"]["requestId"].clone()),
                _ => continue,
            }
            let request = &event["params"]["request"];
            assert_eq!(request["url"], format!("http://upload.test/{mib}"));
            assert_eq!(request["hasPostData"], true);
            let text = request["postData"].as_str().expect("upload text");
            assert_eq!(text.len(), size);
            assert!(text.bytes().all(|byte| byte == 0));
            let entry = request["postDataEntries"][0]["bytes"]
                .as_str()
                .expect("upload bytes");
            assert!(BASE64_STANDARD.decode(entry).unwrap() == text.as_bytes());
        }
        let answer = send_cdp_command(
            &mut socket,
            id + 1,
            "Fetch.failRequest",
            session,
            json!({"requestId": paused.unwrap(), "errorReason": "Aborted"}),
        )
        .await;
        assert!(answer.last().unwrap()["result"].is_object());
    }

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
            navigator.sendBeacon("http://upload.test/beacon-text", "x");
            navigator.sendBeacon("http://upload.test/beacon-blob", blob);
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
    while seen.len() < 14 {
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
        if name.starts_with("beacon-") {
            assert_eq!(request["initialPriority"], "VeryLow", "{event}");
        }
        if network && matches!(name, "blob" | "empty-blob" | "file-form" | "beacon-blob") {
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
                "beacon-text" => assert_eq!(bytes, b"x"),
                "beacon-blob" | "blob" | "bytes" => assert_eq!(bytes, [0, 255, 65]),
                "text-form" => assert!(bytes.windows(5).any(|part| part == b"value")),
                "file-form" => assert!(bytes.windows(3).any(|part| part == [0, 255, 65])),
                _ => panic!("unexpected upload: {name}"),
            }
        }
    }
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn network_post_data_limit_is_per_session_and_counts_upload_bytes() {
    let (cdp_addr, server) = spawn_test_protocol_server().await;
    let endpoint = discover_browser_websocket_url(cdp_addr).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(&endpoint).await.unwrap();
    let context = cdp_create_browser_context(&mut socket, 1).await;
    let page = cdp_create_attached_target(&mut socket, 2, &context).await;
    let first = Some(page.session_id.as_str());
    let attach = send_cdp_command(
        &mut socket,
        4,
        "Target.attachToTarget",
        None,
        json!({"targetId":page.target_id, "flatten":true}),
    )
    .await;
    let other = attach.last().unwrap()["result"]["sessionId"]
        .as_str()
        .unwrap();
    send_cdp_command(
        &mut socket,
        5,
        "Network.enable",
        Some(other),
        json!({"maxPostDataSize":4}),
    )
    .await;
    send_cdp_command(&mut socket, 6, "Fetch.enable", first, json!({})).await;

    for (round, (params, includes_body)) in [
        (json!({"maxPostDataSize":3}), false),
        (json!({"maxPostDataSize":0}), true),
        (json!({"maxPostDataSize":1}), false),
        (json!({}), true),
    ]
    .into_iter()
    .enumerate()
    {
        let id = 10 + round as u64 * 3;
        let reply = send_cdp_command(&mut socket, id, "Network.enable", first, params).await;
        assert!(reply.last().unwrap()["result"].is_object(), "{reply:?}");
        let url = format!("http://upload.test/limit-{round}");
        let expression = format!(
            "void fetch('{url}', {{method:'POST',mode:'no-cors',body:'你a'}}).catch(()=>{{}})"
        );
        send_cdp_command_without_wait(
            &mut socket,
            id + 1,
            "Runtime.evaluate",
            first,
            json!({"expression": expression}),
        )
        .await;

        let mut seen = std::collections::HashSet::new();
        let mut paused = None;
        while seen.len() < 3 {
            let event = tokio::time::timeout(Duration::from_secs(10), recv_ws_json(&mut socket))
                .await
                .expect("two Network events and one Fetch pause");
            let request = &event["params"]["request"];
            if request["url"] != url {
                continue;
            }
            let session = event["sessionId"].as_str().unwrap();
            let show = match event["method"].as_str() {
                Some("Network.requestWillBeSent") if session == other => true,
                Some("Network.requestWillBeSent") if Some(session) == first => includes_body,
                Some("Fetch.requestPaused") => {
                    paused = Some(event["params"]["requestId"].clone());
                    true
                }
                _ => continue,
            };
            assert!(seen.insert((session.to_owned(), event["method"].clone())));
            assert_eq!(request["hasPostData"], true);
            assert_eq!(
                request.get("postData").and_then(serde_json::Value::as_str),
                show.then_some("你a")
            );
            assert_eq!(
                request.get("postDataEntries").cloned(),
                show.then(|| json!([{"bytes":"5L2gYQ=="}]))
            );
        }
        send_cdp_command(
            &mut socket,
            id + 2,
            "Fetch.failRequest",
            first,
            json!({"requestId":paused.unwrap(),"errorReason":"Aborted"}),
        )
        .await;
    }
    abort_test_cdp_server(server).await;
}
