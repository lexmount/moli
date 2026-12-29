use super::*;
use moli_core::LayoutPolicy;

async fn renderer_backend_node_id_for_live_expression(
    ctx: &mut TestContext,
    evaluate_id: u64,
    describe_id: u64,
    expression: &str,
) -> u32 {
    ctx.process_async(json!({
        "id": evaluate_id,
        "method": "Runtime.evaluate",
        "params": { "expression": expression }
    }))
    .await;
    let object_id = take_response_by_id(ctx, evaluate_id)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("Runtime.evaluate should return objectId for {expression}"))
        .to_owned();

    ctx.process_async(json!({
        "id": describe_id,
        "method": "DOM.describeNode",
        "params": { "objectId": object_id }
    }))
    .await;
    let described = take_response_by_id(ctx, describe_id);
    let backend_node_id = described["result"]["node"]["backendNodeId"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .unwrap_or_else(|| panic!("describeNode should return u32 backendNodeId: {described}"));
    assert!(
        moli_core::page::is_renderer_backend_node_id(backend_node_id),
        "live describeNode should use renderer backend id namespace: {described}"
    );
    backend_node_id
}

#[tokio::test(flavor = "multi_thread")]
async fn dom_resolve_geometry_and_mutation_target_loaded_background_owner_without_activation() {
    let mut ctx = TestContext::new();
    let background_url = url::Url::parse("https://background.test/owned").unwrap();
    let background = PageTargetHost::with_url(
        "TID-background".to_owned(),
        Some("SID-background".to_owned()),
        background_url.as_str().to_owned(),
    );

    let mut bc = BrowserContext::new("BID-A".to_owned());
    bc.set_active_target_id("TID-active".to_owned());
    bc.attach_active_session("SID-active".to_owned());
    bc.insert_page_target_host(background);
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.install_buffered_navigation_fixture_for_session_owner(
        background_url,
        "<!doctype html><html><body><section id='owned' data-route='background' style='position:absolute;left:11px;top:13px;width:17px;height:19px'>background</section></body></html>".to_owned(),
        Some("SID-background"),
    )
    .await;
    ctx.wait_until_scheduler_state("background fixture load", |conn| {
        conn.renderer_document_lifecycle_authoritative_state_for_session_owner(Some(
            "SID-background",
        ))
        .is_some_and(|(_, snapshot)| snapshot.load.is_some())
    })
    .await;
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 340,
        "sessionId": "SID-background",
        "method": "Runtime.enable"
    }))
    .await;
    ctx.expect_result(340, json!({}), Some("SID-background"));
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 341,
        "sessionId": "SID-background",
        "method": "DOM.getDocument",
        "params": { "depth": 1 }
    }))
    .await;
    let document = take_response_by_id(&mut ctx, 341);
    let root_id = document["result"]["root"]["nodeId"]
        .as_u64()
        .expect("document root node id");
    let root_backend_node_id = document["result"]["root"]["backendNodeId"]
        .as_u64()
        .expect("document root backend node id");

    ctx.process_async(json!({
        "id": 342,
        "sessionId": "SID-background",
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#owned" }
    }))
    .await;
    let owned_node_id = take_query_selector_node_id(&mut ctx, 342);

    ctx.process_async(json!({
        "id": 343,
        "sessionId": "SID-background",
        "method": "DOM.getAttributes",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    let attributes = take_response_by_id(&mut ctx, 343);
    assert_eq!(attributes["sessionId"], "SID-background");
    assert_eq!(
        attributes["result"]["attributes"],
        json!([
            "id",
            "owned",
            "data-route",
            "background",
            "style",
            "position:absolute;left:11px;top:13px;width:17px;height:19px"
        ])
    );

    ctx.process_async(json!({
        "id": 344,
        "sessionId": "SID-background",
        "method": "DOM.describeNode",
        "params": { "nodeId": owned_node_id, "depth": 1 }
    }))
    .await;
    let described = take_response_by_id(&mut ctx, 344);
    assert_eq!(described["sessionId"], "SID-background");
    assert_eq!(described["result"]["node"]["nodeName"], json!("SECTION"));
    let owned_backend_node_id = described["result"]["node"]["backendNodeId"]
        .as_u64()
        .expect("owned backend node id");

    ctx.process_async(json!({
        "id": 345,
        "sessionId": "SID-background",
        "method": "DOM.pushNodesByBackendIdsToFrontend",
        "params": { "backendNodeIds": [owned_backend_node_id, 999999, root_backend_node_id] }
    }))
    .await;
    let pushed = take_response_by_id(&mut ctx, 345);
    assert_eq!(pushed["sessionId"], "SID-background");
    let pushed_node_ids = pushed["result"]["nodeIds"]
        .as_array()
        .expect("pushed frontend node ids");
    assert_eq!(pushed_node_ids.len(), 3);
    assert_eq!(pushed_node_ids[1], json!(0));
    assert!(pushed_node_ids[0].as_u64().is_some_and(|id| id > 0));
    assert!(pushed_node_ids[2].as_u64().is_some_and(|id| id > 0));

    ctx.process_async(json!({
        "id": 346,
        "sessionId": "SID-background",
        "method": "DOM.resolveNode",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    let resolved = take_response_by_id(&mut ctx, 346);
    assert_eq!(resolved["sessionId"], "SID-background");
    let object_id = resolved["result"]["object"]["objectId"]
        .as_str()
        .expect("resolveNode object id")
        .to_owned();

    ctx.process_async(json!({
        "id": 347,
        "sessionId": "SID-background",
        "method": "DOM.requestNode",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(
        347,
        json!({ "nodeId": owned_node_id }),
        Some("SID-background"),
    );

    ctx.process_async(json!({
        "id": 348,
        "sessionId": "SID-background",
        "method": "DOM.getOuterHTML",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    let outer_html = take_response_by_id(&mut ctx, 348);
    assert_eq!(outer_html["sessionId"], "SID-background");
    assert!(
        outer_html["result"]["outerHTML"]
            .as_str()
            .is_some_and(|html| html.contains("data-route=\"background\""))
    );

    ctx.capture_fixture_layout(Some("SID-background")).await;
    ctx.process_async(json!({
        "id": 349,
        "sessionId": "SID-background",
        "method": "DOM.getBoxModel",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    ctx.expect_result(
        349,
        axis_aligned_box_model(11.0, 13.0, 17, 19),
        Some("SID-background"),
    );

    ctx.process_async(json!({
        "id": 350,
        "sessionId": "SID-background",
        "method": "DOM.getContentQuads",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    ctx.expect_result(
        350,
        json!({ "quads": [axis_aligned_geometry_quad(11.0, 13.0, 17.0, 19.0)] }),
        Some("SID-background"),
    );

    ctx.process_async(json!({
        "id": 351,
        "sessionId": "SID-background",
        "method": "DOM.getNodeForLocation",
        "params": { "x": 12, "y": 14 }
    }))
    .await;
    let node_for_location = take_response_by_id(&mut ctx, 351);
    assert_eq!(node_for_location["sessionId"], "SID-background");
    assert_eq!(
        node_for_location["result"]["backendNodeId"],
        json!(owned_backend_node_id)
    );

    ctx.process_async(json!({
        "id": 352,
        "sessionId": "SID-background",
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    ctx.expect_result(352, json!({}), Some("SID-background"));

    ctx.process_async(json!({
        "id": 353,
        "sessionId": "SID-background",
        "method": "DOM.removeNode",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    let remove_messages = ctx.take_all();
    let mutation_position = remove_messages
        .iter()
        .position(|message| {
            message["method"] == json!("DOM.childNodeRemoved")
                && message["params"]["nodeId"] == json!(owned_node_id)
                && message["sessionId"] == json!("SID-background")
        })
        .expect("background removeNode should publish its DOM mutation");
    let response_position = remove_messages
        .iter()
        .position(|message| message["id"] == json!(353))
        .expect("background removeNode response");
    assert!(mutation_position < response_position);
    assert_eq!(remove_messages[response_position]["result"], json!({}));
    assert_eq!(
        remove_messages[response_position]["sessionId"],
        json!("SID-background")
    );

    ctx.process_async(json!({
        "id": 354,
        "sessionId": "SID-background",
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#owned" }
    }))
    .await;
    assert_eq!(take_query_selector_node_id(&mut ctx, 354), 0);

    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .and_then(BrowserContext::active_target_id),
            Some("TID-active")
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn dom_resolve_geometry_targets_inactive_loaded_owner_without_activation() {
    let mut ctx = TestContext::new();
    let mut active = BrowserContext::new("BID-active".to_owned());
    active.set_active_target_id("TID-active".to_owned());
    active.attach_active_session("SID-active".to_owned());
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(active));

    let mut inactive = BrowserContext::new("BID-inactive".to_owned());
    inactive.set_active_target_id("TID-inactive".to_owned());
    inactive.set_committed_url_for_test("about:blank".to_owned());
    inactive.attach_active_session("SID-inactive".to_owned());
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(inactive));
    ctx.install_navigation_fixture_for_session_owner(
        "data:text/html,<!doctype html><html><body><article id='owned' style='position:absolute;left:7px;top:9px;width:13px;height:15px'>inactive</article></body></html>",
        Some("SID-inactive"),
    )
    .await;
    crate::testing::wait_until_renderer_document_load(
        &mut ctx,
        Some("SID-inactive"),
        "TID-inactive",
        crate::domains::page::LOADER_ID,
    )
    .await;
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 361,
        "sessionId": "SID-inactive",
        "method": "DOM.getDocument",
        "params": { "depth": 1 }
    }))
    .await;
    let root_id = take_response_by_id(&mut ctx, 361)["result"]["root"]["nodeId"]
        .as_u64()
        .expect("document root node id");
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 362,
        "sessionId": "SID-inactive",
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#owned" }
    }))
    .await;
    let owned_node_id = take_query_selector_node_id(&mut ctx, 362);

    ctx.capture_fixture_layout(Some("SID-inactive")).await;
    ctx.process_async(json!({
        "id": 363,
        "sessionId": "SID-inactive",
        "method": "DOM.getBoxModel",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    ctx.expect_result(
        363,
        axis_aligned_box_model(7.0, 9.0, 13, 15),
        Some("SID-inactive"),
    );

    ctx.process_async(json!({
        "id": 364,
        "sessionId": "SID-inactive",
        "method": "DOM.getOuterHTML",
        "params": { "nodeId": owned_node_id }
    }))
    .await;
    let outer_html = take_response_by_id(&mut ctx, 364);
    assert_eq!(outer_html["sessionId"], "SID-inactive");
    assert!(
        outer_html["result"]["outerHTML"]
            .as_str()
            .is_some_and(|html| html.contains("inactive"))
    );
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().map(|bc| bc.id.as_str()),
            Some("BID-active")
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn get_box_model() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><p style='position:absolute;left:10px;top:10px;width:5px;height:5px;margin:0'>box</p></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 3, "method": "DOM.getDocument"}))
        .await;
    let root_id = take_response_by_id(&mut ctx, 3)["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(root_id > 0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "p" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 4)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(node_id > 0);

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.getBoxModel",
        "params": { "nodeId": node_id }
    }))
    .await;
    ctx.expect_result(5, axis_aligned_box_model(10.0, 10.0, 5, 5), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn top_frame_geometry_non_element_waits_for_renderer_completion() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>plain text</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = take_response_by_id(&mut ctx, 2)["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "body" }
    }))
    .await;
    let body_node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(body_node_id > 0);

    ctx.process_async(json!({
        "id": 4,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "document.body.firstChild",
            "returnByValue": false
        }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 4)["result"]["result"]["objectId"]
        .as_str()
        .expect("text node object id")
        .to_owned();

    let raw = json!({
        "id": 5,
        "method": "DOM.getBoxModel",
        "params": { "objectId": object_id }
    })
    .to_string();
    let pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&raw)
            .expect("BiDi top-frame text node geometry should start a renderer command")
    });
    assert_eq!(pending.kind_name(), "Native");
    let messages = complete_pending_command_task_for_test(&mut ctx, pending).await;
    let response = messages
        .iter()
        .find(|message| message["id"] == json!(5))
        .unwrap_or_else(|| {
            panic!("pending BiDi top-frame DOM.getBoxModel should respond: {messages:?}")
        });
    assert_eq!(
        response["error"],
        json!({ "code": -32000, "message": "Node is not an element" })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn geometry_and_remove_node_can_complete_through_pending_command_dispatch() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><p id='target' style='position:absolute;left:10px;top:10px;width:5px;height:5px;margin:0'>box</p></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#target" }
    }))
    .await;
    let node_id = take_query_selector_node_id(&mut ctx, 3);
    assert!(node_id > 0);

    let box_raw = json!({
        "id": 4,
        "method": "DOM.getBoxModel",
        "params": { "nodeId": node_id }
    })
    .to_string();
    let box_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&box_raw)
            .expect("DOM.getBoxModel with nodeId should start as a pending command")
    });
    let box_messages = complete_pending_command_task_for_test(&mut ctx, box_pending).await;
    let box_response = box_messages
        .iter()
        .find(|message| message["id"] == json!(4))
        .expect("pending DOM.getBoxModel should produce a response");
    assert_eq!(
        box_response["result"]["model"]["content"],
        axis_aligned_geometry_quad(10.0, 10.0, 5.0, 5.0)
    );

    ctx.process_async(json!({
        "id": 31,
        "method": "DOM.describeNode",
        "params": { "nodeId": node_id }
    }))
    .await;
    let backend_node_id = take_response_by_id(&mut ctx, 31)["result"]["node"]["backendNodeId"]
        .as_u64()
        .unwrap_or(0);

    let quads_raw = json!({
        "id": 5,
        "method": "DOM.getContentQuads",
        "params": { "backendNodeId": backend_node_id }
    })
    .to_string();
    let quads_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&quads_raw)
            .expect("DOM.getContentQuads with backendNodeId should start as a pending command")
    });
    let quads_messages = complete_pending_command_task_for_test(&mut ctx, quads_pending).await;
    let quads_response = quads_messages
        .iter()
        .find(|message| message["id"] == json!(5))
        .expect("pending DOM.getContentQuads should produce a response");
    assert_eq!(
        quads_response["result"]["quads"],
        json!([axis_aligned_geometry_quad(10.0, 10.0, 5.0, 5.0)])
    );

    let _default_context_id = enable_runtime_and_take_execution_context_id_async(&mut ctx, 6).await;
    let _ = ctx.take_all();
    let resolve_raw = json!({
        "id": 7,
        "method": "DOM.resolveNode",
        "params": { "nodeId": node_id }
    })
    .to_string();
    let resolve_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&resolve_raw)
            .expect("DOM.resolveNode without executionContextId should start as a pending command")
    });
    let resolve_messages = complete_pending_command_task_for_test(&mut ctx, resolve_pending).await;
    let resolve_response = resolve_messages
        .iter()
        .find(|message| message["id"] == json!(7))
        .expect("pending DOM.resolveNode should produce a response");
    assert_eq!(
        resolve_response["result"]["object"]["type"],
        json!("object")
    );
    assert_eq!(
        resolve_response["result"]["object"]["subtype"],
        json!("node")
    );
    assert!(
        resolve_response["result"]["object"]["objectId"]
            .as_str()
            .is_some()
    );
    let resolved_object_id = resolve_response["result"]["object"]["objectId"]
        .as_str()
        .expect("pending DOM.resolveNode should return object id")
        .to_owned();

    let request_raw = json!({
        "id": 10,
        "method": "DOM.requestNode",
        "params": { "objectId": resolved_object_id }
    })
    .to_string();
    let request_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&request_raw)
            .expect("DOM.requestNode with objectId should start as a pending command")
    });
    let request_messages = complete_pending_command_task_for_test(&mut ctx, request_pending).await;
    let request_response = request_messages
        .iter()
        .find(|message| message["id"] == json!(10))
        .expect("pending DOM.requestNode should produce a response");
    assert_eq!(request_response["result"]["nodeId"], json!(node_id));

    let outer_raw = json!({
        "id": 11,
        "method": "DOM.getOuterHTML",
        "params": { "objectId": resolved_object_id }
    })
    .to_string();
    let outer_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&outer_raw)
            .expect("DOM.getOuterHTML with objectId should start as a pending command")
    });
    let outer_messages = complete_pending_command_task_for_test(&mut ctx, outer_pending).await;
    let outer_response = outer_messages
        .iter()
        .find(|message| message["id"] == json!(11))
        .expect("pending DOM.getOuterHTML should produce a response");
    assert_eq!(
        outer_response["result"]["outerHTML"],
        json!(
            "<p id=\"target\" style=\"position:absolute;left:10px;top:10px;width:5px;height:5px;margin:0\">box</p>"
        )
    );

    let box_raw = json!({
        "id": 12,
        "method": "DOM.getBoxModel",
        "params": { "objectId": resolved_object_id }
    })
    .to_string();
    let box_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&box_raw)
            .expect("DOM.getBoxModel with objectId should start as a pending command")
    });
    let box_messages = complete_pending_command_task_for_test(&mut ctx, box_pending).await;
    let box_response = box_messages
        .iter()
        .find(|message| message["id"] == json!(12))
        .expect("pending DOM.getBoxModel should produce a response");
    assert_eq!(
        box_response["result"]["model"]["content"],
        axis_aligned_geometry_quad(10.0, 10.0, 5.0, 5.0)
    );

    let quads_raw = json!({
        "id": 13,
        "method": "DOM.getContentQuads",
        "params": { "objectId": resolved_object_id }
    })
    .to_string();
    let quads_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&quads_raw)
            .expect("DOM.getContentQuads with objectId should start as a pending command")
    });
    let quads_messages = complete_pending_command_task_for_test(&mut ctx, quads_pending).await;
    let quads_response = quads_messages
        .iter()
        .find(|message| message["id"] == json!(13))
        .expect("pending DOM.getContentQuads should produce a response");
    assert_eq!(
        quads_response["result"]["quads"],
        json!([axis_aligned_geometry_quad(10.0, 10.0, 5.0, 5.0)])
    );

    let scroll_raw = json!({
        "id": 14,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": resolved_object_id }
    })
    .to_string();
    let scroll_pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&scroll_raw)
            .expect("DOM.scrollIntoViewIfNeeded with objectId should start as a pending command")
    });
    let scroll_messages = complete_pending_command_task_for_test(&mut ctx, scroll_pending).await;
    let scroll_response = scroll_messages
        .iter()
        .find(|message| message["id"] == json!(14))
        .expect("pending DOM.scrollIntoViewIfNeeded should produce a response");
    assert_eq!(scroll_response["result"], json!({}));

    ctx.process_async(json!({
        "id": 8,
        "method": "DOM.removeNode",
        "params": { "nodeId": node_id }
    }))
    .await;
    let remove_messages = ctx.take_all();
    let remove_response = remove_messages
        .iter()
        .find(|message| message["id"] == json!(8))
        .expect("pending DOM.removeNode should produce a response");
    assert_eq!(remove_response["result"], json!({}));
    let mutation_position = remove_messages
        .iter()
        .position(|message| {
            message["method"] == json!("DOM.childNodeRemoved")
                && message["params"]["nodeId"] == json!(node_id)
        })
        .expect("pending DOM.removeNode should publish its DOM mutation");
    let response_position = remove_messages
        .iter()
        .position(|message| message["id"] == json!(8))
        .expect("pending DOM.removeNode response position");
    assert!(
        mutation_position < response_position,
        "remove mutation must precede its command response: {remove_messages:?}"
    );
    ctx.process_async(json!({
        "id": 9,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#target" }
    }))
    .await;
    assert_eq!(take_query_selector_node_id(&mut ctx, 9), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_box_model_supports_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><p style='position:absolute;left:12px;top:8px;width:7px;height:6px;margin:0'>box</p></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "p" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(node_id > 0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": node_id }
    }))
    .await;
    let backend_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["backendNodeId"]
        .as_u64()
        .expect("described paragraph backend node id");

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.getBoxModel",
        "params": { "backendNodeId": backend_node_id }
    }))
    .await;
    ctx.expect_result(5, axis_aligned_box_model(12.0, 8.0, 7, 6), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_box_model_supports_renderer_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:3px;top:4px;width:9px;height:11px'>box</div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    let backend_node_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        11,
        12,
        "document.querySelector('#box')",
    )
    .await;

    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.getBoxModel",
        "params": { "backendNodeId": backend_node_id }
    }))
    .await;
    ctx.expect_result(13, axis_aligned_box_model(3.0, 4.0, 9, 11), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn renderer_backend_node_id_geometry_is_scoped_to_document_replacement() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='old'>old</div></body></html>",
    )
    .await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    let backend_node_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        11,
        12,
        "document.querySelector('#old')",
    )
    .await;

    ctx.process_async(json!({
        "id": 13,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "document.open(); document.write(\"<!doctype html><html><body><div id='fresh'>fresh</div></body></html>\"); document.close(); document.querySelector('#fresh')"
        }
    }))
    .await;
    let fresh = take_response_by_id(&mut ctx, 13);
    assert!(
        fresh["result"]["result"]["objectId"].as_str().is_some(),
        "replacement element should produce a fresh object: {fresh}"
    );

    ctx.process_async(json!({
        "id": 14,
        "method": "DOM.getBoxModel",
        "params": { "backendNodeId": backend_node_id }
    }))
    .await;
    ctx.expect_error(14, -32000, "Could not find node with given id");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_box_model_supports_object_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:3px;top:4px;width:9px;height:11px'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.getElementById('box')" }
    }))
    .await;
    let object_id = ctx.take_one()["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(!object_id.is_empty());

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.getBoxModel",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(12, axis_aligned_box_model(3.0, 4.0, 9, 11), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn object_id_geometry_reads_captured_document_after_document_open_replacement() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>old text node</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "DOM.getDocument",
        "params": { "depth": -1 }
    }))
    .await;
    let old_document = take_response_by_id(&mut ctx, 11);
    assert_eq!(
        old_document["result"]["root"]["nodeName"],
        json!("#document")
    );

    ctx.process_async(json!({
        "id": 12,
        "method": "Runtime.evaluate",
        "params": {
            "expression": r#"(() => {
                document.open();
                document.write("<!doctype html><html><body><div id='fresh-geometry' style='position:absolute;left:3px;top:4px;width:9px;height:11px'>fresh</div></body></html>");
                document.close();
                return document.querySelector('#fresh-geometry');
            })()"#
        }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 12)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("replacement Runtime.evaluate should return objectId"))
        .to_owned();

    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.getBoxModel",
        "params": { "objectId": object_id.clone() }
    }))
    .await;
    ctx.expect_result(13, axis_aligned_box_model(3.0, 4.0, 9, 11), None);

    ctx.process_async(json!({
        "id": 14,
        "method": "DOM.getContentQuads",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(
        14,
        json!({ "quads": [axis_aligned_geometry_quad(3.0, 4.0, 9.0, 11.0)] }),
        None,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn object_id_box_model_rejects_text_node_but_content_quads_accepts_it() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>hello</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.body.firstChild" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 11)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("Runtime.evaluate should return text node objectId"))
        .to_owned();

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.getBoxModel",
        "params": { "objectId": object_id.clone() }
    }))
    .await;
    ctx.expect_error(12, -32000, "Node is not an element");

    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.getContentQuads",
        "params": { "objectId": object_id }
    }))
    .await;
    let quads = take_response_by_id(&mut ctx, 13);
    assert_non_empty_geometry_quads(&quads["result"]["quads"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_box_model_rejects_non_element_nodes() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>hello</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "body" }
    }))
    .await;
    let body_node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(body_node_id > 0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": body_node_id, "depth": 1 }
    }))
    .await;
    let text_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["children"][0]["nodeId"]
        .as_u64()
        .unwrap_or(0);
    assert!(text_node_id > 0);

    let raw = json!({
        "id": 5,
        "method": "DOM.getBoxModel",
        "params": { "nodeId": text_node_id }
    })
    .to_string();
    let pending = ctx.with_fixture(|conn| {
        conn.try_start_pending_command_dispatch(&raw)
            .expect("non-element DOM.getBoxModel should start a renderer geometry command")
    });
    assert_eq!(pending.kind_name(), "Native");
    let messages = complete_pending_command_task_for_test(&mut ctx, pending).await;
    let response = messages
        .iter()
        .find(|message| message["id"] == json!(5))
        .unwrap_or_else(|| panic!("pending DOM.getBoxModel should respond: {messages:?}"));
    assert_eq!(
        response["error"],
        json!({ "code": -32000, "message": "Node is not an element" })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_have_layout_boxes() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><style>\
         .listbox { height:80px; border:0; padding:0; overflow:hidden; scrollbar-width:none }\
         </style><select class=listbox multiple style='width:200px'>\
         <option>One</option><option>Two</option></select>\
         <select><option>Collapsed</option></select>\
         <select class=listbox size=3 style='width:120px;border:3px solid;padding:0 6px'>\
         <optgroup label=Group><option></option></optgroup>\
         <option hidden>Hidden</option></select>\
         <select class=listbox multiple style='width:4px'><option>Narrow</option></select>\
         <select class=listbox multiple style='width:2px'><option>Very narrow</option></select>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({
        "id": 2,
        "method": "Runtime.evaluate",
        "params": {
            "returnByValue": true,
            "expression": r#"(() => {
                const [first, second, collapsed, empty, hidden, ...narrow] = document.querySelectorAll('option');
                const firstRect = first.getBoundingClientRect();
                const secondRect = second.getBoundingClientRect();
                const selectRect = first.parentElement.getBoundingClientRect();
                const emptyRect = empty.getBoundingClientRect();
                const groupedSelectRect = empty.closest('select').getBoundingClientRect();
                const hasArea = rect => rect.width > 0 && rect.height > 0;
                return {
                    firstHasArea: hasArea(firstRect),
                    secondHasArea: hasArea(secondRect),
                    rowsAreOrdered: firstRect.top < secondRect.top,
                    firstLeftInset: firstRect.left - selectRect.left,
                    firstWidth: firstRect.width,
                    firstOffsetWidth: first.offsetWidth,
                    collapsedHasArea: hasArea(collapsed.getBoundingClientRect()),
                    emptyHasArea: hasArea(emptyRect),
                    emptyLeftInset: emptyRect.left - groupedSelectRect.left,
                    emptyWidth: emptyRect.width,
                    hiddenRectCount: hidden.getClientRects().length,
                    narrowWidths: narrow.map(option => option.getBoundingClientRect().width),
                    narrowRowsHaveArea: narrow.every(option => hasArea(option.getBoundingClientRect())),
                };
            })()"#,
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 2);
    assert_eq!(
        response["result"]["result"]["value"],
        json!({
            "firstHasArea": true,
            "secondHasArea": true,
            "rowsAreOrdered": true,
            "firstLeftInset": 0,
            "firstWidth": 200,
            "firstOffsetWidth": 200,
            "collapsedHasArea": false,
            "emptyHasArea": true,
            "emptyLeftInset": 9,
            "emptyWidth": 102,
            "hiddenRectCount": 0,
            "narrowWidths": [4, 4],
            "narrowRowsHaveArea": true,
        }),
        "option geometry returned by Runtime.evaluate: {response}",
    );

    let option_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        3,
        4,
        "document.querySelector('option')",
    )
    .await;
    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.getContentQuads",
        "params": { "backendNodeId": option_id }
    }))
    .await;
    let quads = take_response_by_id(&mut ctx, 5);
    assert_non_empty_geometry_quads(&quads["result"]["quads"]);
    ctx.process_async(json!({
        "id": 6,
        "method": "DOM.getBoxModel",
        "params": { "backendNodeId": option_id }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 6);
    let model = &response["result"]["model"];
    assert_eq!(model["width"], 200, "option box model: {response}");
    assert_eq!(quads["result"]["quads"][0], model["border"]);
    assert_eq!(model["border"], model["padding"]);
    assert_eq!(
        model["content"][0].as_f64().unwrap() - model["border"][0].as_f64().unwrap(),
        2.0
    );
    assert_eq!(
        model["border"][2].as_f64().unwrap() - model["content"][2].as_f64().unwrap(),
        2.0
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_use_their_own_box_model_inside_the_scrollport() {
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut ctx = TestContext::new_with_layout_policy(policy);
        load_bc(&mut ctx, "BID-A");
        navigate_to_data_html_async(
            &mut ctx,
            1,
            r#"<!doctype html><style>
            select { width:160px; height:60px; padding:0; border:0; font:16px/20px sans-serif }
            option { box-sizing:border-box; height:20px }
            [id=first] { height:30px; border:2px solid; padding-left:7px }
            [id=group] { padding-left:6px; border-left:2px solid }
            </style>
            <select id="list" size="3">
              <option id="first">First</option>
              <optgroup hidden label="Hidden"><option id="hiddenOption">Hidden</option></optgroup>
              <optgroup id="group" label="Group"><option id="grouped">Grouped</option></optgroup>
              <option id="last">Last</option>
            </select>"#,
        )
        .await;
        if policy == LayoutPolicy::Lazy {
            ctx.capture_fixture_layout(None).await;
        }
        let sample = ctx
            .evaluate_fixture_expression(
                r#"(() => {
                    const rect = element => element.getBoundingClientRect();
                    globalThis.firstTop = rect(first).top;
                    const sample = {
                        firstHeight: rect(first).height,
                        lastHeight: rect(last).height,
                        groupFollowsFirst: rect(group).top === rect(first).bottom,
                        groupIncludesHeading: rect(grouped).top > rect(group).top,
                        groupInset: rect(grouped).left - rect(group).left,
                        scrollportWidth: list.clientWidth,
                        rowFillsScrollport: rect(first).width === list.clientWidth,
                        contentOverflows: list.scrollHeight > list.clientHeight,
                        hiddenGroupHasNoRow: hiddenOption.getClientRects().length === 0,
                    };
                    list.scrollTop = list.scrollHeight;
                    return sample;
                })()"#,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            sample["value"],
            json!({
                "firstHeight": 30,
                "lastHeight": 20,
                "groupFollowsFirst": true,
                "groupIncludesHeading": true,
                "groupInset": 8,
                "scrollportWidth": 160,
                "rowFillsScrollport": true,
                "contentOverflows": true,
                "hiddenGroupHasNoRow": true,
            }),
            "{policy:?}: {sample}",
        );
        if policy == LayoutPolicy::Lazy {
            ctx.capture_fixture_layout(None).await;
        }
        let scrolled = ctx
            .evaluate_fixture_expression(
                r#"(() => {
                    const offset = list.scrollTop;
                    const target = last.getBoundingClientRect();
                    return {
                        hasOffset: offset > 0,
                        rowTracksScroll: first.getBoundingClientRect().top === firstTop - offset,
                        hitLastRow: document.elementFromPoint(target.left + 10, target.top + 10) === last,
                    };
                })()"#,
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            scrolled["value"],
            json!({ "hasOffset": true, "rowTracksScroll": true, "hitLastRow": true }),
            "{policy:?}: {scrolled}",
        );
        for (changes, check) in [
            (
                "group.hidden = true",
                "grouped.getClientRects().length === 0",
            ),
            ("list.size = 1", "first.getClientRects().length === 0"),
            (
                "list.size = 3",
                "first.getBoundingClientRect().height === 30",
            ),
            (
                "const wrapper = document.createElement('div'); const bold = document.createElement('b'); last.before(wrapper); wrapper.append(bold); bold.append(last)",
                "last.getBoundingClientRect().height === 20 && last.parentElement.parentElement.getClientRects().length === 1",
            ),
            (
                "last.parentElement.hidden = true",
                "last.getClientRects().length === 0",
            ),
        ] {
            ctx.evaluate_fixture_expression(changes, false)
                .await
                .unwrap();
            if policy == LayoutPolicy::Lazy {
                ctx.capture_fixture_layout(None).await;
            }
            let result = ctx.evaluate_fixture_expression(check, false).await.unwrap();
            assert_eq!(result["value"], true, "{policy:?}: {changes}: {result}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_keep_native_outer_sizing_in_flex_grid_and_vertical_flow() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        r#"<!doctype html><style>
        select { margin:0; padding:0; border:0; scrollbar-width:none; font:16px/20px sans-serif }
        .tall { height:30px; min-width:65px; box-sizing:border-box }
        [id=vertical] { writing-mode:vertical-rl; inline-size:100px; block-size:44px }
        [id=vertical] option { block-size:22px; box-sizing:border-box }
        </style>
        <div style="display:flex;align-items:start"><select size="2">
          <option class="tall">A</option><option>B</option><option>C</option><option>D</option>
        </select></div>
        <div style="display:grid;justify-items:start"><select size="2">
          <option class="tall">A</option><option>B</option><option>C</option><option>D</option>
        </select></div>
        <select id="vertical" size="2"><option>A</option><option>B</option><option>C</option></select>"#,
    )
    .await;
    ctx.capture_fixture_layout(None).await;
    let sample = ctx
        .evaluate_fixture_expression(
            r#"(() => {
                const rect = element => element.getBoundingClientRect();
                const controls = [...document.querySelectorAll('div > select')].map(select => ({
                    width: rect(select).width,
                    height: rect(select).height,
                    tallRow: rect(select.options[0]).height,
                    optionsOverflow: rect(select.options[3]).bottom > rect(select).bottom,
                }));
                const [a, b, c] = [...vertical.options].map(rect);
                return {
                    controls,
                    verticalRow: [a.width, a.height],
                    verticalOrder: a.right === rect(vertical).right && b.right === a.left && c.right === b.left,
                };
            })()"#,
            false,
        )
        .await
        .unwrap();
    let expected_control =
        json!({"width": 65, "height": 60, "tallRow": 30, "optionsOverflow": true});
    assert_eq!(
        sample["value"],
        json!({ "controls": [expected_control, expected_control], "verticalRow": [22, 100], "verticalOrder": true }),
        "{sample}",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_preserve_out_of_flow_geometry() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Realtime);
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        r#"<!doctype html><style>
        select { display:block; width:200px; height:100px; border:0; padding:0; scrollbar-width:none }
        option.abs { position:absolute; left:10px; top:12px; box-sizing:border-box;
                     width:40px; height:20px; min-height:0; padding:0 }
        </style>
        <select id="positioned" size="3" style="position:relative">
          <option>Normal</option><option class="abs">Inside</option>
        </select>
        <div id="outside" style="position:relative">
          <select size="3"><option>Normal</option><option class="abs">Outside</option></select>
        </div>"#,
    )
    .await;
    let sample = ctx
        .evaluate_fixture_expression(
            r#"['positioned', 'outside'].map(id => {
                const container = document.getElementById(id);
                const option = container.querySelector('.abs');
                const cb = container.getBoundingClientRect();
                const rect = option.getBoundingClientRect();
                const hit = document.elementFromPoint(rect.left + 5, rect.top + 5) === option;
                return [rect.left - cb.left, rect.top - cb.top, rect.width, rect.height, hit];
            })"#,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        sample["value"],
        json!([[10, 12, 40, 20, true], [10, 12, 40, 20, true]]),
        "{sample}",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_size_the_control_at_the_used_inline_size() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Realtime);
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        r#"<!doctype html><style>
        select { display:block; width:200px; padding:0; border:0; font:16px/20px sans-serif }
        .padded option { height:20px; min-height:0; box-sizing:content-box; padding:10% 0 }
        [id=wrapped] { max-width:110px; scrollbar-width:none }
        [id=wrapped] optgroup { padding:0 20px }
        [id=wrapped] option { white-space:normal }
        </style>
        <select id="padded" class="padded" size="2" style="scrollbar-width:none">
          <option>A</option><option>B</option>
        </select>
        <select id="overflowing" class="padded" size="2">
          <option>A</option><option>B</option><option>C</option>
        </select>
        <select id="wrapped" size="2">
          <optgroup label="A"><option>one two three four five six seven eight</option></optgroup>
        </select>"#,
    )
    .await;
    let sample = ctx
        .evaluate_fixture_expression(
            r#"(() => {
                const rect = node => node.getBoundingClientRect();
                const padded = document.getElementById('padded');
                const overflowing = document.getElementById('overflowing');
                const wrapped = document.getElementById('wrapped');
                const overflowingRow = rect(overflowing.options[0]);
                const wrappedRow = rect(wrapped.options[0]);
                const nestedRows = ['contents', 'inline-flex', 'table-cell'].map(display => {
                    const select = document.createElement('select');
                    select.size = 2;
                    const wrapper = document.createElement('div');
                    wrapper.style.display = display;
                    const option = new Option('Tall');
                    option.style.cssText = 'height:60px;min-height:0;padding:0';
                    wrapper.append(option);
                    select.append(wrapper);
                    document.body.append(select);
                    return [rect(select).height, rect(option).height];
                });
                return {
                    paddedHeight: rect(padded).height,
                    paddedRowHeight: rect(padded.options[0]).height,
                    overflowingSize: [overflowing.clientWidth, rect(overflowing).height],
                    overflowingRowSize: [overflowingRow.width, overflowingRow.height],
                    overflowingScrollHeight: overflowing.scrollHeight,
                    wrappedRowWidth: wrappedRow.width,
                    wraps: wrappedRow.height > 21,
                    wrappedFitsTwoRows: Math.abs(rect(wrapped).height - 2 * wrappedRow.height) < 0.04,
                    nestedRows,
                };
            })()"#,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        sample["value"],
        json!({
            "paddedHeight": 120,
            "paddedRowHeight": 60,
            "overflowingSize": [200, 120],
            "overflowingRowSize": [200, 60],
            "overflowingScrollHeight": 180,
            "wrappedRowWidth": 70,
            "wraps": true,
            "wrappedFitsTwoRows": true,
            "nestedRows": [[120, 60], [120, 60], [120, 60]],
        }),
        "{sample}",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn listbox_options_contribute_used_sizes_in_inline_and_table_layout() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Realtime);
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        r#"<!doctype html><style>
        select { display:block; width:200px; padding:0; border:0; font:16px/20px sans-serif }
        option { width:40px; height:60px; min-height:0; padding:0 }
        </style>"#,
    )
    .await;
    let sample = ctx
        .evaluate_fixture_expression(
            r#"(() => {
                const cases = {
                    'inline-block': 'display:inline-block',
                    'float': 'float:left',
                    'block-in-float': '',
                    'inline-in-fixed-float': 'display:inline-block',
                    'table-cell': 'display:table-cell',
                    'table-caption': 'display:table-caption',
                    'stretched-cell': 'display:table-cell;height:20px',
                };
                return Object.fromEntries(Object.entries(cases).map(([name, style]) => {
                    const select = document.createElement('select');
                    select.size = 2;
                    const option = new Option('Tall');
                    option.style.cssText = style;
                    if (name === 'block-in-float' || name === 'inline-in-fixed-float') {
                        const inline = document.createElement('span');
                        inline.style.cssText = 'display:inline-block;width:1px;height:1px';
                        const wrapper = document.createElement('div');
                        wrapper.style.cssText = 'float:left;width:100px';
                        if (name === 'inline-in-fixed-float') wrapper.style.height = '20px';
                        wrapper.append(option);
                        select.append(inline, wrapper);
                    } else {
                        select.append(option);
                    }
                    if (name === 'stretched-cell') {
                        const sibling = document.createElement('div');
                        sibling.style.cssText = 'display:table-cell;height:60px';
                        select.append(sibling);
                    }
                    document.body.append(select);
                    return [name, [option.getBoundingClientRect().height,
                                   select.getBoundingClientRect().height]];
                }));
            })()"#,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        sample["value"],
        json!({
            "inline-block": [60, 120],
            "float": [60, 40],
            "block-in-float": [60, 120],
            "inline-in-fixed-float": [60, 120],
            "table-cell": [60, 120],
            "table-caption": [60, 120],
            "stretched-cell": [60, 120],
        }),
        "{sample}",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_returns_single_quad_for_element() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><p style='position:absolute;left:10px;top:10px;width:5px;height:5px;margin:0'>box</p></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "p" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.getContentQuads",
        "params": { "nodeId": node_id }
    }))
    .await;
    ctx.expect_result(
        4,
        json!({ "quads": [axis_aligned_geometry_quad(10.0, 10.0, 5.0, 5.0)] }),
        None,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_supports_object_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:3px;top:4px;width:9px;height:11px'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.getElementById('box')" }
    }))
    .await;
    let object_id = ctx.take_one()["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.getContentQuads",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(
        12,
        json!({ "quads": [axis_aligned_geometry_quad(3.0, 4.0, 9.0, 11.0)] }),
        None,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_supports_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:6px;top:7px;width:8px;height:9px'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#box" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": node_id }
    }))
    .await;
    let backend_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["backendNodeId"]
        .as_u64()
        .expect("described DIV backend node id");

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.getContentQuads",
        "params": { "backendNodeId": backend_node_id }
    }))
    .await;
    let quads = take_response_by_id(&mut ctx, 5);
    assert_non_empty_geometry_quads(&quads["result"]["quads"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_supports_renderer_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:6px;top:7px;width:8px;height:9px'>box</div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    let backend_node_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        11,
        12,
        "document.querySelector('#box')",
    )
    .await;

    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.getContentQuads",
        "params": { "backendNodeId": backend_node_id }
    }))
    .await;
    ctx.expect_result(
        13,
        json!({ "quads": [axis_aligned_geometry_quad(6.0, 7.0, 8.0, 9.0)] }),
        None,
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_without_page_errors() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    ctx.process_async(json!({
        "id": 1,
        "method": "DOM.getContentQuads",
        "params": { "nodeId": 1 }
    }))
    .await;
    ctx.expect_error(1, -32000, "NoDocumentLoaded");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_invalid_node_errors() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div></div></body></html>",
    )
    .await;

    ctx.process_async(json!({
        "id": 2,
        "method": "DOM.getContentQuads",
        "params": { "nodeId": 999 }
    }))
    .await;
    ctx.expect_error(2, -32000, "Could not find node with given id");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_accepts_connected_rendered_text_node() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>hello</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "body" }
    }))
    .await;
    let body_node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": body_node_id, "depth": 1 }
    }))
    .await;
    let text_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["children"][0]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.getContentQuads",
        "params": { "nodeId": text_node_id }
    }))
    .await;
    let quads = take_response_by_id(&mut ctx, 5);
    assert_non_empty_geometry_quads(&quads["result"]["quads"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_and_box_model_for_split_inline_omit_empty_edge_quads() {
    let html = r#"<!doctype html><html><head><style>html,body{margin:0;padding:0;font:16px/20px sans-serif}</style></head><body><a id="a1" href="/a1"><div style="width:120px;height:20px">Block child</div></a><a id="a2" href="/a2"><div style="display:flex;width:120px;height:20px"><span>x</span><span>y</span></div></a><a id="a3" href="/a3">before<div style="width:100px;height:20px">block</div>after</a><a id="a4" href="/a4"> <div style="width:120px;height:20px">ws</div> </a><a id="empty" href="/empty"></a></body></html>"#;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut ctx = TestContext::new_with_layout_policy(policy);
        load_bc(&mut ctx, "BID-A");
        ctx.process_async(json!({
            "id": 1,
            "method": "Emulation.setDeviceMetricsOverride",
            "params": { "width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": false }
        }))
        .await;
        let _ = take_response_by_id(&mut ctx, 1);
        navigate_to_data_html_async(&mut ctx, 2, html).await;
        if policy == LayoutPolicy::Lazy {
            ctx.capture_fixture_layout(None).await;
        }

        ctx.process_async(json!({"id": 3, "method": "DOM.getDocument"}))
            .await;
        let root_id = take_response_by_id(&mut ctx, 3)["result"]["root"]["nodeId"]
            .as_u64()
            .unwrap_or(0);

        let mut next_id = 10u64;
        for (selector, expected_quads, expected_box_width) in [
            ("#a1", 1usize, 800i64),
            ("#a2", 1usize, 800i64),
            ("#a3", 3usize, 800i64),
            ("#a4", 1usize, 800i64),
            ("#empty", 1usize, 0i64),
        ] {
            let qid = next_id;
            next_id += 1;
            ctx.process_async(json!({
                "id": qid,
                "method": "DOM.querySelector",
                "params": { "nodeId": root_id, "selector": selector }
            }))
            .await;
            let node_id = take_response_by_id(&mut ctx, qid)["result"]["nodeId"]
                .as_u64()
                .unwrap_or(0);

            let cqid = next_id;
            next_id += 1;
            ctx.process_async(json!({
                "id": cqid,
                "method": "DOM.getContentQuads",
                "params": { "nodeId": node_id }
            }))
            .await;
            let quads_resp = take_response_by_id(&mut ctx, cqid);
            let quads = quads_resp["result"]["quads"].as_array().unwrap_or_else(|| {
                panic!("{policy:?} {selector}: missing content quads in {quads_resp}")
            });
            assert_eq!(
                quads.len(),
                expected_quads,
                "{policy:?} {selector}: quads={quads:?}"
            );
            if selector != "#empty" {
                for quad in quads {
                    let pts = quad.as_array().expect("quad points");
                    let width = (pts[2].as_f64().unwrap() - pts[0].as_f64().unwrap()).abs();
                    let height = (pts[5].as_f64().unwrap() - pts[1].as_f64().unwrap()).abs();
                    assert!(
                        width > 0.0 && height > 0.0,
                        "{policy:?} {selector}: empty quad emitted: {quad:?}"
                    );
                }
            }
            if matches!(selector, "#a1" | "#a2" | "#a4") {
                let pts = quads[0].as_array().expect("quad points");
                assert_eq!(pts[2].as_f64().unwrap() - pts[0].as_f64().unwrap(), 120.0);
                assert_eq!(pts[5].as_f64().unwrap() - pts[1].as_f64().unwrap(), 20.0);
            }

            let bmid = next_id;
            next_id += 1;
            ctx.process_async(json!({
                "id": bmid,
                "method": "DOM.getBoxModel",
                "params": { "nodeId": node_id }
            }))
            .await;
            let bm_resp = take_response_by_id(&mut ctx, bmid);
            assert_eq!(
                bm_resp["result"]["model"]["width"].as_i64(),
                Some(expected_box_width),
                "{policy:?} {selector}: boxModel={bm_resp}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_preserves_decorated_split_inline_edge_quads() {
    let html = r#"<!doctype html><html><head><style>html,body{margin:0;padding:0;font:16px/20px sans-serif}</style></head><body><a id="padded" href="/p" style="padding:10px"><div style="width:120px;height:20px">card</div></a><a id="bordered" href="/b" style="border:2px solid black"><div style="width:120px;height:20px">card</div></a></body></html>"#;

    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Realtime);
    load_bc(&mut ctx, "BID-A");
    ctx.process_async(json!({
        "id": 1,
        "method": "Emulation.setDeviceMetricsOverride",
        "params": { "width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": false }
    }))
    .await;
    let _ = take_response_by_id(&mut ctx, 1);
    navigate_to_data_html_async(&mut ctx, 2, html).await;

    ctx.process_async(json!({"id": 3, "method": "DOM.getDocument"}))
        .await;
    let root_id = take_response_by_id(&mut ctx, 3)["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    let mut next_id = 10u64;
    for (selector, edge_width) in [("#padded", 20.0), ("#bordered", 4.0)] {
        let qid = next_id;
        next_id += 1;
        ctx.process_async(json!({
            "id": qid,
            "method": "DOM.querySelector",
            "params": { "nodeId": root_id, "selector": selector }
        }))
        .await;
        let node_id = take_response_by_id(&mut ctx, qid)["result"]["nodeId"]
            .as_u64()
            .unwrap_or(0);

        let cqid = next_id;
        next_id += 1;
        ctx.process_async(json!({
            "id": cqid,
            "method": "DOM.getContentQuads",
            "params": { "nodeId": node_id }
        }))
        .await;
        let quads_resp = take_response_by_id(&mut ctx, cqid);
        let quads = quads_resp["result"]["quads"]
            .as_array()
            .unwrap_or_else(|| panic!("{selector}: missing content quads in {quads_resp}"));
        assert_eq!(quads.len(), 3, "{selector}: quads={quads:?}");
        let widths: Vec<f64> = quads
            .iter()
            .map(|quad| {
                let pts = quad.as_array().expect("quad points");
                let width = (pts[2].as_f64().unwrap() - pts[0].as_f64().unwrap()).abs();
                let height = (pts[5].as_f64().unwrap() - pts[1].as_f64().unwrap()).abs();
                assert!(
                    width > 0.0 && height > 0.0,
                    "{selector}: empty quad emitted: {quad:?}"
                );
                width
            })
            .collect();
        assert_eq!(widths, vec![edge_width, 120.0, edge_width]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_content_quads_invalid_params_error() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    ctx.process_async(json!({
        "id": 1,
        "method": "DOM.getContentQuads"
    }))
    .await;
    ctx.expect_error(1, -32602, "InvalidParams");
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_uses_real_layout_hit_testing() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='behind' style='position:absolute;left:10px;top:10px;width:60px;height:60px'></div><button id='front' style='position:absolute;left:20px;top:20px;width:20px;height:20px'>hit</button></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;
    let expected_backend_node_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        2,
        3,
        "document.getElementById('front')",
    )
    .await;

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.getNodeForLocation",
        "params": { "x": 25, "y": 25 }
    }))
    .await;

    let response = take_response_by_id(&mut ctx, 4);
    assert_eq!(
        response["result"]["backendNodeId"],
        json!(expected_backend_node_id)
    );
    assert!(
        response["result"].get("nodeId").is_none(),
        "a hit before DOM.getDocument must expose backend identity only: {response}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_can_hit_inert_overlay() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        r#"<!doctype html><style>
        .box { position: absolute; inset: 0; width: 100px; height: 100px; }
        </style><div id="under" class="box"></div>
        <div id="over" class="box" style="z-index: 1" inert></div>"#,
    )
    .await;
    ctx.capture_fixture_layout(None).await;
    let under = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        2,
        3,
        "document.getElementById('under')",
    )
    .await;
    let over = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        4,
        5,
        "document.getElementById('over')",
    )
    .await;

    for (id, ignore_pointer_events_none, expected) in [(6, false, under), (7, true, over)] {
        ctx.process_async(json!({
            "id": id,
            "method": "DOM.getNodeForLocation",
            "params": { "x": 25, "y": 25, "ignorePointerEventsNone": ignore_pointer_events_none }
        }))
        .await;
        let response = take_response_by_id(&mut ctx, id);
        assert_eq!(
            response["result"]["backendNodeId"],
            json!(expected),
            "{response}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_stays_in_the_inert_viewport_document() {
    for policy in [
        LayoutPolicy::Mock,
        LayoutPolicy::Lazy,
        LayoutPolicy::Realtime,
    ] {
        let mut ctx = TestContext::new_with_layout_policy(policy);
        load_bc(&mut ctx, "BID-A");
        navigate_to_data_html_async(
            &mut ctx,
            1,
            r#"<!doctype html><style>html,body{margin:0}</style>
            <iframe id="frame" style="position:absolute;left:65px;top:45px;width:80px;height:64px;border:8px solid"
                srcdoc="<!doctype html><style>html,body{margin:0}button{width:58px;height:24px}</style><button>child</button>"></iframe>"#,
        )
        .await;
        if policy.uses_real_layout() {
            ctx.capture_fixture_layout(None).await;
        }
        let child_frame = child_frame_id_for_single_iframe_async(&mut ctx, 2).await;
        let parent_root = renderer_backend_node_id_for_live_expression(
            &mut ctx,
            3,
            4,
            "document.documentElement",
        )
        .await;
        let child_root = renderer_backend_node_id_for_live_expression(
            &mut ctx,
            5,
            6,
            "frame.contentDocument.documentElement",
        )
        .await;
        let child_button = renderer_backend_node_id_for_live_expression(
            &mut ctx,
            7,
            8,
            "frame.contentDocument.querySelector('button')",
        )
        .await;
        let owner = renderer_backend_node_id_for_live_expression(&mut ctx, 9, 10, "frame").await;
        let geometry = ctx
            .evaluate_fixture_expression(
                r#"
                frame.contentDocument.documentElement.inert = true;
                const rect = frame.getBoundingClientRect();
                [Math.round(rect.left), Math.round(rect.top), innerWidth]
                "#,
                false,
            )
            .await
            .unwrap();
        let left = geometry["value"][0].as_i64().unwrap();
        let top = geometry["value"][1].as_i64().unwrap();
        let viewport_width = geometry["value"][2].as_i64().unwrap();
        // Mock's 300px owner box extends beyond its child's 80px viewport.
        // With real layout, the corresponding owner hit is on the border.
        let (inset, outside_child) = if policy.uses_real_layout() {
            (8, 2)
        } else {
            (0, 85)
        };
        let x = left + inset + 10;
        let y = top + inset + 10;

        for (id, x, ignore, expected_node, expected_frame) in [
            (11, x, false, child_root, child_frame.as_str()),
            (12, x, true, child_button, child_frame.as_str()),
            (13, left + outside_child, false, owner, "TID-1"),
        ] {
            ctx.process_async(json!({
                "id": id,
                "method": "DOM.getNodeForLocation",
                "params": { "x": x, "y": y, "ignorePointerEventsNone": ignore }
            }))
            .await;
            let response = take_response_by_id(&mut ctx, id);
            assert_eq!(
                response["result"]["backendNodeId"],
                json!(expected_node),
                "{policy:?}: {response}"
            );
            assert_eq!(response["result"]["frameId"], json!(expected_frame));
        }

        ctx.evaluate_fixture_expression("document.documentElement.inert = true", false)
            .await
            .unwrap();
        ctx.process_async(json!({
            "id": 14,
            "method": "DOM.getNodeForLocation",
            "params": { "x": x, "y": y }
        }))
        .await;
        let response = take_response_by_id(&mut ctx, 14);
        assert_eq!(
            response["result"]["backendNodeId"],
            json!(parent_root),
            "{policy:?}: {response}"
        );
        assert_eq!(response["result"]["frameId"], json!("TID-1"));

        for (id, x) in [(15, -1), (16, viewport_width)] {
            ctx.process_async(json!({
                "id": id,
                "method": "DOM.getNodeForLocation",
                "params": { "x": x, "y": y }
            }))
            .await;
            ctx.expect_error(id, -32000, "No node found at given location");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_hits_atomic_input_in_front_of_wrapping_label() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><form><p><label>Customer name: <input name=custname></label></p></form></body></html>",
    )
    .await;

    let input_backend = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        2,
        3,
        "document.querySelector('input')",
    )
    .await;
    let label_backend = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        4,
        5,
        "document.querySelector('label')",
    )
    .await;

    ctx.process_async(json!({
        "id": 6,
        "method": "DOM.getContentQuads",
        "params": { "backendNodeId": input_backend }
    }))
    .await;
    let quad = take_response_by_id(&mut ctx, 6)["result"]["quads"][0]
        .as_array()
        .expect("the input has one content quad")
        .clone();
    let x1 = quad[0].as_f64().unwrap_or_default();
    let y1 = quad[1].as_f64().unwrap_or_default();
    let x2 = quad[4].as_f64().unwrap_or_default();
    let y2 = quad[5].as_f64().unwrap_or_default();
    assert!(
        x2 > x1 && y2 > y1 + 2.0,
        "the input box must be non-trivially sized for the baseline repro, got x {x1}..{x2}, y {y1}..{y2}"
    );

    let cx = ((x1 + x2) / 2.0).round() as i64;
    let mid_y = ((y1 + y2) / 2.0).round() as i64;
    let mut id = 10;
    for y in [(y1 + 1.0).round() as i64, mid_y, (y2 - 1.0).round() as i64] {
        ctx.process_async(json!({
            "id": id,
            "method": "DOM.getNodeForLocation",
            "params": { "x": cx, "y": y }
        }))
        .await;
        let hit = take_response_by_id(&mut ctx, id);
        assert_eq!(
            hit["result"]["backendNodeId"],
            json!(input_backend),
            "a point inside the input box at y={y} must hit the input, not the wrapping label"
        );
        id += 1;
    }

    ctx.process_async(json!({
        "id": id,
        "method": "DOM.getNodeForLocation",
        "params": { "x": (x1 - 4.0).max(0.0).round() as i64, "y": mid_y }
    }))
    .await;
    let hit = take_response_by_id(&mut ctx, id);
    assert_eq!(
        hit["result"]["backendNodeId"],
        json!(label_backend),
        "a point over the label text to the left of the input must still hit the wrapping label"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_preserves_atomic_inline_descendants_and_border_hits() {
    assert_inline_hit_fixture(
        include_str!("atomic_inline_hit_test.html"),
        include_str!("atomic_inline_hit_test.js"),
        &[
            "input",
            "atomic",
            "inner",
            "outer-atomic",
            "inner-atomic",
            "nested-inner",
            "atomic-block",
            "block-child",
        ],
        68,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_preserves_atomic_inline_local_and_sibling_paint_order() {
    assert_inline_hit_fixture(
        include_str!("atomic_inline_paint_order.html"),
        include_str!("atomic_inline_paint_order.js"),
        &[
            "floating-order",
            "later-order",
            "atomic-top-order",
            "bare-order",
        ],
        12,
    )
    .await;
}

async fn assert_inline_hit_fixture(html: &str, script: &str, ids: &[&str], sample_count: usize) {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(&mut ctx, 1, html).await;

    let mut command_id = 2;
    let mut backend_ids = std::collections::HashMap::new();
    for &id in ids {
        let backend_id = renderer_backend_node_id_for_live_expression(
            &mut ctx,
            command_id,
            command_id + 1,
            &format!("document.getElementById({})", json!(id)),
        )
        .await;
        backend_ids.insert(id, backend_id);
        command_id += 2;
    }

    ctx.process_async(json!({
        "id": command_id,
        "method": "Runtime.evaluate",
        "params": {
            "expression": format!("({script})()"),
            "returnByValue": true
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, command_id);
    let samples = response["result"]["result"]["value"]
        .as_array()
        .unwrap_or_else(|| panic!("the hit-test fixture must return samples: {response}"));
    assert_eq!(samples.len(), sample_count);

    for sample in samples {
        command_id += 1;
        let expected = sample["expected"].as_str().unwrap();
        ctx.process_async(json!({
            "id": command_id,
            "method": "DOM.getNodeForLocation",
            "params": { "x": sample["x"], "y": sample["y"] }
        }))
        .await;
        let hit = take_response_by_id(&mut ctx, command_id);
        assert_eq!(
            hit["result"]["backendNodeId"],
            json!(backend_ids[expected]),
            "CDP must hit the descendant or atomic border at {sample}: {hit}"
        );
        assert_eq!(sample["elementFromPoint"], expected, "{sample}");
        let expected_elements = sample["expectedElements"].as_str().unwrap_or(expected);
        assert_eq!(sample["elementsFromPoint"], expected_elements, "{sample}");
    }
    if samples.iter().any(|sample| sample["pixel"].is_array()) {
        use base64::Engine as _;
        command_id += 1;
        ctx.process_async(json!({"id": command_id, "method": "Page.captureScreenshot"}))
            .await;
        let response = take_response_by_id(&mut ctx, command_id);
        let png = base64::engine::general_purpose::STANDARD
            .decode(response["result"]["data"].as_str().unwrap())
            .unwrap();
        let image = moli_image::decode_png(&png).unwrap();
        for sample in samples.iter().filter(|sample| sample["pixel"].is_array()) {
            let x = sample["x"].as_u64().unwrap() as u32;
            let y = sample["y"].as_u64().unwrap() as u32;
            assert!(x < image.width && y < image.height);
            let offset = ((y * image.width + x) * 4) as usize;
            assert_eq!(
                json!(image.rgba[offset..offset + 4]),
                sample["pixel"],
                "{sample}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_mock_policy_uses_compatibility_geometry() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Mock);
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='behind' style='position:absolute;left:10px;top:10px;width:60px;height:60px'></div><button id='front' style='position:absolute;left:20px;top:20px;width:20px;height:20px'>hit</button></body></html>",
    )
    .await;

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.getNodeForLocation",
        "params": { "x": 10, "y": 25 }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 4);
    assert!(
        response["result"]["backendNodeId"]
            .as_u64()
            .is_some_and(|id| id > 0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_hit_testing_skips_inert_candidates() {
    let mut ctx = TestContext::new_with_layout_policy(LayoutPolicy::Mock);
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><main id='under'><button id='over'>Action</button></main>",
    )
    .await;
    let under = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        2,
        3,
        "document.getElementById('under')",
    )
    .await;
    let over = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        4,
        5,
        "document.getElementById('over')",
    )
    .await;

    ctx.process_async(json!({
        "id": 6,
        "method": "Runtime.evaluate",
        "params": {
            "expression": r#"
                document.getElementById('over').inert = true;
                [document.elementFromPoint(50, 10)?.id,
                 document.elementsFromPoint(50, 10).map(element => element.id || element.localName)]
            "#,
            "returnByValue": true
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 6);
    assert_eq!(
        response["result"]["result"]["value"],
        json!(["under", ["under", "html"]]),
        "{response}"
    );

    for (id, ignore_pointer_events_none, expected) in [(7, false, under), (8, true, over)] {
        ctx.process_async(json!({
            "id": id,
            "method": "DOM.getNodeForLocation",
            "params": { "x": 50, "y": 10, "ignorePointerEventsNone": ignore_pointer_events_none }
        }))
        .await;
        let response = take_response_by_id(&mut ctx, id);
        assert_eq!(
            response["result"]["backendNodeId"],
            json!(expected),
            "{response}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn get_node_for_location_negative_coordinates_report_no_hit() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box' style='position:absolute;left:10px;top:10px;width:10px;height:10px'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({
        "id": 2,
        "method": "DOM.getNodeForLocation",
        "params": {
            "x": -50,
            "y": -50,
            "includeUserAgentShadowDOM": true,
            "ignorePointerEventsNone": true
        }
    }))
    .await;

    ctx.expect_error(2, -32000, "No node found at given location");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_accepts_element_node() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    // Keep the text-row scenario while making its height independent of fonts.
    let rows = "<div style='height:4vh'>row</div>".repeat(60);
    let url = format!(
        "data:text/html,<!doctype html><html><body>{rows}<div id='box'></div></body></html>"
    );

    navigate_to_url_and_wait_for_load_async(&mut ctx, 1, url).await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#box" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": node_id }
    }))
    .await;
    ctx.expect_result(4, json!({}), None);

    ctx.process_async(json!({
        "id": 5,
        "method": "Runtime.evaluate",
        "params": { "expression": "window.scrollY" }
    }))
    .await;
    let scroll = take_response_by_id(&mut ctx, 5)["result"]["result"]["value"]
        .as_f64()
        .unwrap_or_default();
    assert!(scroll > 0.0, "DOM command should update observable scrollY");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_accepts_document_node() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": root_id }
    }))
    .await;
    ctx.expect_result(3, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_accepts_connected_rendered_text_node() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>hello</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "body" }
    }))
    .await;
    let body_node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": body_node_id, "depth": 1 }
    }))
    .await;
    let text_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["children"][0]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": text_node_id }
    }))
    .await;
    ctx.expect_result(5, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_without_page_errors() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    ctx.process_async(json!({
        "id": 1,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": 1 }
    }))
    .await;
    ctx.expect_error(1, -32000, "NoDocumentLoaded");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_invalid_node_errors() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div></div></body></html>",
    )
    .await;

    ctx.process_async(json!({
        "id": 2,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "nodeId": 999 }
    }))
    .await;
    ctx.expect_error(2, -32000, "Could not find node with given id");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_supports_object_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    // Keep the text-row scenario while making its height independent of fonts.
    let rows = "<div style='height:4vh'>row</div>".repeat(60);
    let url = format!(
        "data:text/html,<!doctype html><html><body>{rows}<div id='box'></div></body></html>"
    );

    navigate_to_url_and_wait_for_load_async(&mut ctx, 1, url).await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.getElementById('box')" }
    }))
    .await;
    let object_id = ctx.take_one()["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(12, json!({}), None);

    ctx.process_async(json!({
        "id": 13,
        "method": "Runtime.evaluate",
        "params": { "expression": "window.scrollY" }
    }))
    .await;
    let scroll = take_response_by_id(&mut ctx, 13)["result"]["result"]["value"]
        .as_f64()
        .unwrap_or_default();
    assert!(
        scroll > 0.0,
        "objectId path should update observable scrollY"
    );
}

// Ported from Chromium's inspector-protocol/dom/dom-scrollIntoViewIfNeeded.js.
#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_uses_first_rendered_child_of_display_contents() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    // Keep the text-row scenario while making its height independent of fonts.
    let rows = "<div style='height:4vh'>row</div>".repeat(60);
    let url = format!(
        "data:text/html,<!doctype html><body>{rows}<button id=contents style='display:contents'>target</button></body>"
    );
    navigate_to_url_and_wait_for_load_async(&mut ctx, 30, url).await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({
        "id": 31,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.querySelector('#contents')" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 31)["result"]["result"]["objectId"]
        .as_str()
        .expect("display:contents object id")
        .to_owned();
    ctx.process_async(json!({
        "id": 32,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(32, json!({}), None);

    ctx.process_async(json!({
        "id": 33,
        "method": "Runtime.evaluate",
        "params": { "expression": "window.scrollY" }
    }))
    .await;
    assert!(
        take_response_by_id(&mut ctx, 33)["result"]["result"]["value"]
            .as_f64()
            .is_some_and(|scroll_y| scroll_y > 0.0),
        "the display:contents element should use its rendered descendant geometry"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_honors_stylesheet_display_and_visibility() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    let rows = "<div>row</div>".repeat(60);
    let url = format!(
        "data:text/html,<!doctype html><style>.contents{{display:contents}}.none{{display:none}}.invisible{{visibility:hidden}}</style><body>{rows}<button id=contents class=contents>contents text</button><div id=none class=none><span>suppressed child</span></div><button id=invisible class=invisible>invisible box</button></body>"
    );
    navigate_to_url_and_wait_for_load_async(&mut ctx, 60, url).await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({
        "id": 67,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "['#contents', '#none', '#invisible'].map(selector => getComputedStyle(document.querySelector(selector)).display + ':' + getComputedStyle(document.querySelector(selector)).visibility).join('|')",
            "returnByValue": true
        }
    }))
    .await;
    let styles = take_response_by_id(&mut ctx, 67);
    assert_eq!(
        styles["result"]["result"]["value"],
        json!("contents:visible|none:visible|inline-block:hidden")
    );

    for (evaluate_id, command_id, selector, should_succeed) in [
        (61, 62, "#contents", true),
        (63, 64, "#none", false),
        (65, 66, "#invisible", true),
    ] {
        ctx.process_async(json!({
            "id": evaluate_id,
            "method": "Runtime.evaluate",
            "params": { "expression": format!("document.querySelector('{selector}')") }
        }))
        .await;
        let object_id = take_response_by_id(&mut ctx, evaluate_id)["result"]["result"]["objectId"]
            .as_str()
            .expect("element object id")
            .to_owned();
        ctx.process_async(json!({
            "id": command_id,
            "method": "DOM.scrollIntoViewIfNeeded",
            "params": { "objectId": object_id }
        }))
        .await;
        if should_succeed {
            ctx.expect_result(command_id, json!({}), None);
        } else {
            ctx.expect_error(command_id, -32000, "Node does not have a layout object");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_rejects_hidden_input_like_chromium() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        34,
        "<!doctype html><body><input id=hidden-input type=hidden></body>",
    )
    .await;
    ctx.process_async(json!({
        "id": 35,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.querySelector('#hidden-input')" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 35)["result"]["result"]["objectId"]
        .as_str()
        .expect("hidden input object id")
        .to_owned();
    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 36,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_error(36, -32000, "Node does not have a layout object");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_distinguishes_detached_node_from_missing_geometry() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        37,
        "<!doctype html><body><div id=target></div></body>",
    )
    .await;
    ctx.process_async(json!({
        "id": 38,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "globalThis.detachedScrollTarget = document.querySelector('#target'); detachedScrollTarget.remove(); detachedScrollTarget"
        }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 38)["result"]["result"]["objectId"]
        .as_str()
        .expect("detached object id")
        .to_owned();
    ctx.process_async(json!({
        "id": 39,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_error(39, -32000, "Node is detached from document");
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_observes_style_change_after_explicit_capture() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        40,
        "<!doctype html><body><div id=spacer style='height:24px'></div><div id=target></div></body>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 41,
        "method": "Runtime.evaluate",
        "params": {
            "expression": "document.querySelector('#spacer').style.height = '2000px'; document.querySelector('#target')"
        }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 41)["result"]["result"]["objectId"]
        .as_str()
        .expect("style-updated target object id")
        .to_owned();
    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 42,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(42, json!({}), None);
    ctx.process_async(json!({
        "id": 43,
        "method": "Runtime.evaluate",
        "params": { "expression": "window.scrollY" }
    }))
    .await;
    assert!(
        take_response_by_id(&mut ctx, 43)["result"]["result"]["value"]
            .as_f64()
            .is_some_and(|scroll_y| scroll_y > 0.0),
        "scroll geometry must observe the explicitly captured style mutation"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_clamps_relative_rect_to_document_scroll_range() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    let rows = "<div>row</div>".repeat(60);
    let url = format!("data:text/html,<!doctype html><body>{rows}<div id=target></div></body>");
    navigate_to_url_and_wait_for_load_async(&mut ctx, 44, url).await;
    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 45,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.querySelector('#target')" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 45)["result"]["result"]["objectId"]
        .as_str()
        .expect("relative rect target object id")
        .to_owned();

    let mut observed = Vec::new();
    for (command_id, y) in [(46, 0), (49, 20)] {
        ctx.process_async(json!({
            "id": command_id,
            "method": "DOM.scrollIntoViewIfNeeded",
            "params": {
                "objectId": object_id.as_str(),
                "rect": { "x": 0, "y": y, "width": 0, "height": 0 }
            }
        }))
        .await;
        ctx.expect_result(command_id, json!({}), None);
        ctx.process_async(json!({
            "id": command_id + 1,
            "method": "Runtime.evaluate",
            "params": { "expression": "window.scrollY" }
        }))
        .await;
        observed.push(
            take_response_by_id(&mut ctx, command_id + 1)["result"]["result"]["value"]
                .as_f64()
                .expect("scrollY"),
        );
        ctx.process_async(json!({
            "id": command_id + 2,
            "method": "Runtime.evaluate",
            "params": { "expression": "window.scrollTo(0, 0)" }
        }))
        .await;
        take_response_by_id(&mut ctx, command_id + 2);
    }
    // Chromium 147 clamps both points to the document's maximum scroll offset:
    // a relative point beyond a zero-height element at the end of the document
    // does not extend the scrollable overflow area.
    assert_eq!(observed[1], observed[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_supports_document_object_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 11)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("Runtime.evaluate should return document objectId"))
        .to_owned();

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(12, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_object_id_reads_captured_document_after_document_open_replacement()
 {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>old text node</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "DOM.getDocument",
        "params": { "depth": -1 }
    }))
    .await;
    let old_document = take_response_by_id(&mut ctx, 11);
    assert_eq!(
        old_document["result"]["root"]["nodeName"],
        json!("#document")
    );

    ctx.process_async(json!({
        "id": 12,
        "method": "Runtime.evaluate",
        "params": {
            "expression": r#"(() => {
                document.open();
                document.write("<!doctype html><html><body><div id='fresh-scroll'>fresh</div></body></html>");
                document.close();
                return document.querySelector('#fresh-scroll');
            })()"#
        }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 12)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("replacement Runtime.evaluate should return objectId"))
        .to_owned();

    ctx.capture_fixture_layout(None).await;
    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(13, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_object_id_accepts_connected_rendered_text_node() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body>hello</body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    ctx.process_async(json!({
        "id": 11,
        "method": "Runtime.evaluate",
        "params": { "expression": "document.body.firstChild" }
    }))
    .await;
    let object_id = take_response_by_id(&mut ctx, 11)["result"]["result"]["objectId"]
        .as_str()
        .unwrap_or_else(|| panic!("Runtime.evaluate should return text node objectId"))
        .to_owned();

    ctx.process_async(json!({
        "id": 12,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": { "objectId": object_id }
    }))
    .await;
    ctx.expect_result(12, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_supports_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box'></div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    ctx.process_async(json!({"id": 2, "method": "DOM.getDocument"}))
        .await;
    let root_id = ctx.take_one()["result"]["root"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 3,
        "method": "DOM.querySelector",
        "params": { "nodeId": root_id, "selector": "#box" }
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 3)["result"]["nodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 4,
        "method": "DOM.describeNode",
        "params": { "nodeId": node_id }
    }))
    .await;
    let backend_node_id = take_response_by_id(&mut ctx, 4)["result"]["node"]["backendNodeId"]
        .as_u64()
        .unwrap_or(0);

    ctx.process_async(json!({
        "id": 5,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": {
            "backendNodeId": backend_node_id,
            "rect": { "x": 1, "y": 2, "width": 3, "height": 4 }
        }
    }))
    .await;
    ctx.expect_result(5, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_supports_renderer_backend_node_id() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");
    navigate_to_data_html_async(
        &mut ctx,
        1,
        "<!doctype html><html><body><div id='box'>box</div></body></html>",
    )
    .await;
    ctx.capture_fixture_layout(None).await;

    let _ = enable_runtime_and_take_execution_context_id_async(&mut ctx, 10).await;
    let _ = ctx.take_all();

    let backend_node_id = renderer_backend_node_id_for_live_expression(
        &mut ctx,
        11,
        12,
        "document.querySelector('#box')",
    )
    .await;

    ctx.process_async(json!({
        "id": 13,
        "method": "DOM.scrollIntoViewIfNeeded",
        "params": {
            "backendNodeId": backend_node_id,
            "rect": { "x": 1, "y": 2, "width": 3, "height": 4 }
        }
    }))
    .await;
    ctx.expect_result(13, json!({}), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn scroll_into_view_if_needed_invalid_params_error() {
    let mut ctx = TestContext::new();
    load_bc(&mut ctx, "BID-A");

    ctx.process_async(json!({
        "id": 1,
        "method": "DOM.scrollIntoViewIfNeeded"
    }))
    .await;
    ctx.expect_error(1, -32602, "InvalidParams");
}
