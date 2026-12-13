use super::*;
use serde_json::Value;

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open_inspector() -> (tokio::task::JoinHandle<()>, Inspector, TestCdpTargetSession) {
    let (addr, server) = spawn_test_protocol_server().await;
    let (mut socket, _) = connect_async(discover_browser_websocket_url(addr).await.unwrap())
        .await
        .unwrap();
    let html = r#"<!doctype html>
        <style>body{margin:0} #a{width:80px;height:80px;background:red}</style>
        <div id=a></div><i id=b></i><i id=c></i><i id=d></i><i id=e></i><i id=f></i>
        <script>
        window.input = [];
        for (const type of ['mousedown','mouseup','click','keydown']) {
            document.addEventListener(type, () => input.push(type));
        }
        </script>"#;
    let url = format!(
        "data:text/html,{}",
        percent_encoding::utf8_percent_encode(html, percent_encoding::NON_ALPHANUMERIC)
    );
    let target = open_screenshot_target(&mut socket, &url).await;
    let mut client = Inspector { socket, id: 6 };
    for method in ["Runtime.enable", "DOM.enable", "Overlay.enable"] {
        client.call(&target.session_id, method, json!({})).await;
    }
    (server, client, target)
}

struct Inspector {
    socket: Socket,
    id: u64,
}

impl Inspector {
    async fn call(&mut self, session: &str, method: &str, params: Value) -> Value {
        self.id += 1;
        let messages =
            send_cdp_command(&mut self.socket, self.id, method, Some(session), params).await;
        assert_cdp_success(&messages, self.id);
        response_by_id(&messages, self.id)["result"].clone()
    }

    async fn second_session(&mut self, target: &TestCdpTargetSession) -> String {
        self.id += 1;
        let attached = send_cdp_command(
            &mut self.socket,
            self.id,
            "Target.attachToTarget",
            None,
            json!({"targetId":target.target_id, "flatten":true}),
        )
        .await;
        let session = response_by_id(&attached, self.id)["result"]["sessionId"]
            .as_str()
            .unwrap();
        self.call(session, "Runtime.enable", json!({})).await;
        session.to_owned()
    }

    async fn isolated_world(&mut self, session: &str, frame: &Value) -> i64 {
        self.call(
            session,
            "Page.createIsolatedWorld",
            json!({"frameId": frame["id"], "worldName": "inspector-test"}),
        )
        .await["executionContextId"]
            .as_i64()
            .unwrap()
    }

    async fn console(&mut self, session: &str, world: Option<i64>, expression: &str) -> Value {
        let mut params = json!({
            "expression": expression,
            "includeCommandLineAPI": true,
            "returnByValue": true,
            "awaitPromise": true,
        });
        if let Some(id) = world {
            params["contextId"] = json!(id);
        }
        let mut reply = self.call(session, "Runtime.evaluate", params).await;
        assert!(reply.get("exceptionDetails").is_none(), "{reply}");
        reply["result"]["value"].take()
    }

    async fn sample(&mut self, session: &str) -> [u8; 4] {
        self.id += 1;
        let (width, _, image) = decode_png(&capture_png(&mut self.socket, session, self.id).await);
        pixel(&image, width, 20, 20)
    }

    async fn click(&mut self, session: &str) {
        for kind in ["mousePressed", "mouseReleased"] {
            self.call(session, "Input.dispatchMouseEvent", mouse(kind))
                .await;
        }
    }

    async fn input(&mut self, session: &str) -> Value {
        self.call(
            session,
            "Runtime.evaluate",
            json!({"expression":"window.input","returnByValue":true}),
        )
        .await["result"]["value"]
            .take()
    }

    // The command response and the inspector notification may arrive in either order.
    async fn dispatch_and_wait(
        &mut self,
        session: &str,
        method: &str,
        params: Value,
        event: &str,
    ) -> Value {
        self.id += 1;
        let id = self.id;
        send_cdp_command_without_wait(&mut self.socket, id, method, Some(session), params).await;
        let mut reply = false;
        let mut notice = None;
        recv_until_match(&mut self.socket, |msg| {
            if msg["id"] == id {
                reply = true;
                assert!(msg.get("error").is_none(), "{msg}");
            }
            if msg["method"] == event && msg["sessionId"] == session {
                notice = Some(msg["params"].clone());
            }
            reply && notice.is_some()
        })
        .await;
        notice.unwrap()
    }
}

fn inspect() -> Value {
    json!({"mode":"searchForNode","highlightConfig":{"contentColor":{"r":0,"g":0,"b":255,"a":1}}})
}

fn mouse(kind: &str) -> Value {
    json!({"type":kind,"x":20,"y":20,"button":"left","clickCount":1})
}

#[tokio::test]
async fn websocket_cdp_inspector_history_is_session_local_and_console_only() {
    let (server, mut c, target) = open_inspector().await;
    let session = &target.session_id;
    let other = c.second_session(&target).await;
    let root = c.call(session, "DOM.getDocument", json!({})).await;
    for selector in ["#a", "#b", "#c", "#d", "#e", "#f"] {
        let found = c
            .call(
                session,
                "DOM.querySelector",
                json!({"nodeId":root["root"]["nodeId"],"selector":selector}),
            )
            .await;
        c.call(
            session,
            "DOM.setInspectedNode",
            json!({"nodeId":found["nodeId"]}),
        )
        .await;
    }
    for (sid, api, expression, expected) in [
        (
            session,
            true,
            "[$0,$1,$2,$3,$4].map(n=>n.id).join('')",
            "fedcb",
        ),
        (session, false, "typeof $0", "undefined"),
        (&other, true, "typeof $0", "undefined"),
    ] {
        let result = c
            .call(
                sid,
                "Runtime.evaluate",
                json!({"expression":expression,"includeCommandLineAPI":api,"returnByValue":true}),
            )
            .await;
        assert_eq!(result["result"]["value"], expected, "{result}");
    }
    let tree = c.call(session, "Page.getFrameTree", json!({})).await;
    let world = c.isolated_world(session, &tree["frameTree"]["frame"]).await;
    let in_world = r#"
        const nodes = [$0, $1, $2, $3, $4];
        $0.localMarker = 42;
        $0.setAttribute("data-shared", "yes");
        nodes.every((n, i) => n === document.getElementById("fedcb"[i])) &&
            $0 instanceof HTMLElement && $0.localMarker === 42
    "#;
    assert_eq!(c.console(session, Some(world), in_world).await, true);
    let in_main = r#"
        $0 === document.getElementById("f") &&
            $0.localMarker === undefined && $0.getAttribute("data-shared") === "yes"
    "#;
    assert_eq!(c.console(session, None, in_main).await, true);
    let remove = "($0.remove(), [$0.id, $0.localMarker, $0.isConnected])";
    assert_eq!(
        c.console(session, Some(world), remove).await,
        json!(["f", 42, false])
    );
    // Removing a node leaves its owner intact. Moving it to a document
    // without a Window hides the selection until the node comes back.
    for destination in [
        "document.implementation.createHTMLDocument('').body",
        "document.createElement('template').content",
    ] {
        let adopt =
            format!("({destination}.appendChild(nodes[0]), $0 === null && $1 === nodes[1])");
        assert_eq!(c.console(session, Some(world), &adopt).await, true);
        assert_eq!(c.console(session, None, "$0 === null").await, true);
        let restore =
            "(document.body.appendChild(nodes[0]), $0 === nodes[0] && $0.localMarker === 42)";
        assert_eq!(c.console(session, Some(world), restore).await, true);
    }
    let _ = c.socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_inspector_does_not_expose_nodes_to_an_unrelated_origin() {
    let (server, mut c, target) = open_inspector().await;
    let session = &target.session_id;
    let root = c.call(session, "DOM.getDocument", json!({})).await;
    c.call(
        session,
        "DOM.setInspectedNode",
        json!({"nodeId":root["root"]["nodeId"]}),
    )
    .await;
    let create_frame = r#"
        const selected = $0;
        new Promise(resolve => {
            const frame = document.createElement('iframe');
            frame.onload = () => resolve(selected === document);
            frame.src = 'data:text/html,<p>other origin</p>';
            document.body.appendChild(frame);
        })
    "#;
    assert_eq!(c.console(session, None, create_frame).await, true);
    let tree = c.call(session, "Page.getFrameTree", json!({})).await;
    let child = &tree["frameTree"]["childFrames"][0]["frame"];
    let world = c.isolated_world(session, child).await;
    // Chromium distinguishes an inaccessible selection from an empty slot.
    let probe = "[window !== top, $0 === null, typeof $1]";
    assert_eq!(
        c.console(session, Some(world), probe).await,
        json!([true, true, "undefined"])
    );
    let _ = c.socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_inspector_consumes_pick_and_escape_then_restores_input() {
    let (server, mut c, target) = open_inspector().await;
    let session = &target.session_id;
    let root = c.call(session, "DOM.getDocument", json!({})).await;
    let found = c
        .call(
            session,
            "DOM.querySelector",
            json!({"nodeId":root["root"]["nodeId"],"selector":"#a"}),
        )
        .await;
    let node = c
        .call(
            session,
            "DOM.describeNode",
            json!({"nodeId":found["nodeId"]}),
        )
        .await;
    c.call(session, "Overlay.setInspectMode", inspect()).await;
    let hover = c
        .dispatch_and_wait(
            session,
            "Input.dispatchMouseEvent",
            mouse("mouseMoved"),
            "Overlay.nodeHighlightRequested",
        )
        .await;
    assert_eq!(hover["nodeId"], found["nodeId"]);
    let pick = c
        .dispatch_and_wait(
            session,
            "Input.dispatchMouseEvent",
            mouse("mousePressed"),
            "Overlay.inspectNodeRequested",
        )
        .await;
    assert_eq!(pick["backendNodeId"], node["node"]["backendNodeId"]);
    c.call(session, "Overlay.setInspectMode", json!({"mode":"none"}))
        .await;
    c.call(session, "Input.dispatchMouseEvent", mouse("mouseReleased"))
        .await;

    let escape =
        json!({"type":"rawKeyDown","key":"Escape","code":"Escape","windowsVirtualKeyCode":27});
    c.call(session, "Overlay.setInspectMode", inspect()).await;
    c.dispatch_and_wait(
        session,
        "Input.dispatchKeyEvent",
        escape.clone(),
        "Overlay.inspectModeCanceled",
    )
    .await;
    c.call(session, "Input.dispatchKeyEvent", escape).await;
    c.click(session).await;
    assert_eq!(
        c.input(session).await,
        json!(["keydown", "mousedown", "mouseup", "click"])
    );
    let _ = c.socket.close(None).await;
    abort_test_cdp_server(server).await;
}

#[tokio::test]
async fn websocket_cdp_inspector_detach_releases_overlay_and_input_for_other_session() {
    let (server, mut c, target) = open_inspector().await;
    let owner = &target.session_id;
    let other = c.second_session(&target).await;
    c.call(owner, "Overlay.setInspectMode", inspect()).await;
    c.call(&other, "Input.dispatchMouseEvent", mouse("mouseMoved"))
        .await;
    assert_eq!(c.sample(&other).await, [0, 0, 255, 255]);
    c.id += 1;
    let detached = send_cdp_command(
        &mut c.socket,
        c.id,
        "Target.detachFromTarget",
        None,
        json!({"sessionId":owner}),
    )
    .await;
    assert_cdp_success(&detached, c.id);
    // Browser revocation must be visible to the very next screenshot.
    assert_eq!(c.sample(&other).await, [255, 0, 0, 255]);
    c.click(&other).await;
    assert_eq!(
        c.input(&other).await,
        json!(["mousedown", "mouseup", "click"])
    );
    let _ = c.socket.close(None).await;
    abort_test_cdp_server(server).await;
}
