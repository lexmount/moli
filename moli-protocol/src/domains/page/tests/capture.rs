use super::*;
use crate::conn::{Cmd, CommandDispatchContext};
use crate::domains::page::{
    PageCommandTaskStep, completion::complete_finite, try_start_page_command_dispatch,
};
use serde_json::Value;

mod emulation;

#[tokio::test(flavor = "multi_thread")]
async fn native_snapshot_reads_live_url_and_html_before_adapter_settlement() {
    use moli_core::{RendererNativeOperation, RendererNativeProtocolResponse, RendererPageCommand};
    let mut ctx = TestContext::new();
    let original_url = "https://snapshot.test/start";
    load_bc_with_target(&mut ctx, "BID-SNAPSHOT", "TID-SNAPSHOT", original_url);
    ctx.install_buffered_navigation_fixture_for_session_owner(
        url::Url::parse(original_url).unwrap(),
        "<!doctype html><body>original</body>".to_owned(),
        None,
    )
    .await;
    let (pending, guard) = ctx.with_fixture(|conn| conn.loaded_page_mut_for_protocol_access(None).unwrap()
        .start_cdp_call(1200, None, RendererNativeOperation::new(
            RendererPageCommand::EvaluateExpression {
                expression: "history.replaceState(null, '', '#current'); document.body.innerHTML = '<p>snapshot current</p>'".to_owned(),
                await_promise: false,
            },
            |reply| { reply.unwrap(); RendererNativeProtocolResponse::success(json!({})) },
        )).unwrap());
    // The renderer is done, but its adapter has not applied the new Page state.
    // A later handler must capture live document metadata independently.
    let held_completion = pending.wait().await.unwrap();
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.loaded_page_mut_for_protocol_access(None)
                .unwrap()
                .final_url()
                .as_str(),
            original_url
        )
    });
    let commands = [
        (1201, "Page.captureSnapshot"),
        (1202, "Page.getFrameTree"),
        (1203, "Page.getResourceTree"),
    ]
    .into_iter()
    .map(|(id, method)| {
        let raw = json!({"id": id, "method": method}).to_string();
        let pending =
            ctx.with_fixture(|conn| conn.try_start_pending_command_dispatch(&raw).unwrap());
        assert_eq!(pending.kind_name(), "Native");
        pending
    })
    .collect::<Vec<_>>();
    let mut commands = commands.into_iter();
    let pending = commands.next().unwrap();
    let (messages, _) = ctx
        .complete_command_task_step_for_test(crate::conn::CdpCommandTaskStep::Pending(Box::new(
            pending,
        )))
        .await;
    let response = messages
        .iter()
        .find(|message| message["id"] == 1201)
        .unwrap();
    let snapshot = response["result"]["data"].as_str().unwrap();
    assert!(
        snapshot.contains("Content-Location: https://snapshot.test/start#current\r\n"),
        "{snapshot}"
    );
    let html = snapshot
        .split("\r\n\r\n")
        .nth(2)
        .unwrap()
        .split("\r\n--")
        .next()
        .unwrap();
    let html = BASE64_STANDARD.decode(html).unwrap();
    assert!(
        String::from_utf8(html)
            .unwrap()
            .contains("<p>snapshot current</p>")
    );
    for (id, pending) in [1202, 1203].into_iter().zip(commands) {
        let (messages, _) = ctx
            .complete_command_task_step_for_test(crate::conn::CdpCommandTaskStep::Pending(
                Box::new(pending),
            ))
            .await;
        let response = messages.iter().find(|message| message["id"] == id).unwrap();
        assert_eq!(
            response["result"]["frameTree"]["frame"]["url"],
            "https://snapshot.test/start#current"
        );
        if id == 1203 {
            assert!(response["result"]["frameTree"]["resources"].is_array());
        }
    }
    assert!(guard.cancel_or_published().await.is_some());
    drop(held_completion);
}

/// cdp.page: captureScreenshot – invalid image format
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_bad_format() {
    let mut ctx = TestContext::new();
    for (id, format) in [(10, "jpg"), (12, "pcx")] {
        ctx.process_async(json!({
            "id": id,
            "method": "Page.captureScreenshot",
            "params": {"format": format}
        }))
        .await;
        ctx.expect_error(id, -32602, "Invalid image format");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_encodes_jpeg_and_rejects_webp() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-JPEG",
        "TID-SCREENSHOT-JPEG",
        "SID-SCREENSHOT-JPEG",
        "data:text/html,<style>html%7Bbackground-color%3Argb(255,0,0)%7D</style>",
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-JPEG", 4, 3, 1.0, 149).await;

    ctx.process_async(json!({
        "id": 13,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-JPEG",
        "params": {"format": "jpeg", "quality": 70}
    }))
    .await;
    let jpeg = screenshot_bytes(&take_response_by_id(&mut ctx, 13));
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    assert_eq!(&jpeg[jpeg.len() - 2..], &[0xff, 0xd9]);
    let decoded = moli_image::decode_jpeg(&jpeg)
        .expect("captureScreenshot JPEG should decode through moli-image");
    assert_eq!((decoded.width, decoded.height), (4, 3));

    ctx.process_async(json!({
        "id": 14,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-JPEG",
        "params": {"format": "webp"}
    }))
    .await;
    ctx.expect_error(
        14,
        -32000,
        "Page.captureScreenshot option 'format' is not supported.",
    );
}

/// cdp.page: captureScreenshot – a committed document is required
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_without_document_reports_no_document_loaded() {
    let mut ctx = TestContext::new();
    ctx.process_async(json!({"id": 11, "method": "Page.captureScreenshot"}))
        .await;
    ctx.expect_error(11, -32000, "NoDocumentLoaded");
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_accepts_default_equivalent_options() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-DEFAULT",
        "TID-SCREENSHOT-DEFAULT",
        "SID-SCREENSHOT-DEFAULT",
        "data:text/html,<style>html%7Bbackground-color%3Argb(255,0,0)%7D</style>",
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-DEFAULT", 4, 3, 1.0, 150).await;
    ctx.process_async(json!({
        "id": 15,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-DEFAULT",
        "params": {
            "format": "png",
            "quality": 100,
            "fromSurface": true,
            "captureBeyondViewport": false,
            "optimizeForSpeed": false
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 15);
    let png = screenshot_png_bytes(&response);
    assert_png_dimensions(&png, 4, 3);
    assert_eq!(response["sessionId"], json!("SID-SCREENSHOT-DEFAULT"));
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_draws_and_clears_devtools_highlights() {
    let mut ctx = TestContext::new();
    let session = "SID-OVERLAY";
    let fixture = screenshot_data_url(
        "<!doctype html><style>body{margin:0} #box{width:8px;height:8px}</style><div id=box></div>",
    );
    install_active_screenshot_page(&mut ctx, "BID-OVERLAY", "TID-OVERLAY", session, &fixture).await;
    set_screenshot_viewport(&mut ctx, session, 16, 16, 1.0, 150).await;
    for (id, method) in [(151, "DOM.enable"), (152, "Overlay.enable")] {
        ctx.process_async(json!({"id":id,"sessionId":session,"method":method}))
            .await;
        ctx.expect_result(id, json!({}), Some(session));
    }
    ctx.process_async(
        json!({"id":153,"sessionId":session,"method":"DOM.getDocument","params":{"depth":0}}),
    )
    .await;
    let root = take_response_by_id(&mut ctx, 153)["result"]["root"]["nodeId"].clone();
    ctx.process_async(json!({"id":154,"sessionId":session,"method":"DOM.querySelector","params":{"nodeId":root,"selector":"#box"}})).await;
    let node = take_response_by_id(&mut ctx, 154)["result"]["nodeId"].clone();
    for (id, method, params, pixel) in [
        (
            155,
            "DOM.highlightNode",
            json!({
                "nodeId":node, "highlightConfig":{"contentColor":{"r":0,"g":255,"b":0}}
            }),
            [0, 255, 0, 255],
        ),
        (
            156,
            "Overlay.highlightRect",
            json!({
                "x":2,"y":2,"width":8,"height":8,"color":{"r":255,"g":0,"b":0}
            }),
            [255, 0, 0, 255],
        ),
        (157, "DOM.hideHighlight", json!({}), [255; 4]),
    ] {
        ctx.process_async(json!({"id":id,"sessionId":session,"method":method,"params":params}))
            .await;
        ctx.expect_result(id, json!({}), Some(session));
        ctx.process_async(
            json!({"id":id+10,"sessionId":session,"method":"Page.captureScreenshot"}),
        )
        .await;
        let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, id + 10));
        assert_eq!(decode_png_pixel(&png, 3, 3), pixel, "{method}");
        assert_eq!(decode_png_pixel(&png, 13, 13), [255; 4]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_draws_only_margin_outside_the_border_box() {
    let mut ctx = TestContext::new();
    let session = "SID-MARGIN-OVERLAY";
    let fixture = screenshot_data_url(
        "<!doctype html><style>
        html,body{margin:0;background:white;overflow:hidden}
        div{position:absolute;top:30px;width:20px;height:20px}
        #negative{left:30px;margin:-4px}
        #mixed{left:70px;margin:6px -4px -4px 6px}
        </style><div id=negative></div><div id=mixed></div>",
    );
    install_active_screenshot_page(&mut ctx, "BID", "TID", session, &fixture).await;
    set_screenshot_viewport(&mut ctx, session, 112, 72, 1.0, 160).await;
    for (id, method) in [(161, "DOM.enable"), (162, "Overlay.enable")] {
        ctx.process_async(json!({"id":id,"sessionId":session,"method":method}))
            .await;
        ctx.expect_result(id, json!({}), Some(session));
    }
    ctx.process_async(
        json!({"id":163,"sessionId":session,"method":"DOM.getDocument","params":{"depth":0}}),
    )
    .await;
    let root = take_response_by_id(&mut ctx, 163)["result"]["root"]["nodeId"].clone();
    ctx.process_async(json!({"id":164,"sessionId":session,"method":"Page.captureScreenshot"}))
        .await;
    let baseline = screenshot_png_bytes(&take_response_by_id(&mut ctx, 164));

    for (id, selector) in [(165, "#negative"), (168, "#mixed")] {
        ctx.process_async(json!({
            "id": id, "sessionId": session, "method": "DOM.querySelector",
            "params": {"nodeId": root, "selector":selector}
        }))
        .await;
        let node = take_response_by_id(&mut ctx, id)["result"]["nodeId"].clone();
        ctx.process_async(json!({
            "id": id + 1, "sessionId":session, "method":"Overlay.highlightNode",
            "params":{"nodeId":node,"highlightConfig":{"marginColor":{"r":255,"g":0,"b":0}}}
        }))
        .await;
        ctx.expect_result(id + 1, json!({}), Some(session));
        ctx.process_async(json!({"id":id+2,"sessionId":session,"method":"Page.captureScreenshot"}))
            .await;
        let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, id + 2));
        if selector == "#negative" {
            assert!(
                png == baseline,
                "a fully inset margin must leave the capture unchanged"
            );
        } else {
            // The mixed margin extends six pixels on the top and left and
            // recedes four pixels inside the border on the bottom and right.
            assert_eq!(decode_png_pixel(&png, 72, 44), [255, 0, 0, 255]);
            assert_eq!(decode_png_pixel(&png, 82, 32), [255, 0, 0, 255]);
            for (x, y) in [(84, 44), (94, 44), (84, 54), (68, 40)] {
                assert_eq!(decode_png_pixel(&png, x, y), [255; 4], "({x}, {y})");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_applies_base_background_alpha_clear_and_css_priority() {
    let mut ctx = TestContext::new();
    let fixture = screenshot_data_url(
        r#"<!doctype html>
        <style>html,body{margin:0;overflow:hidden}
        #box{width:4px;height:4px;background:lime}
        iframe{position:absolute;left:8px;top:0;width:4px;height:4px;border:0}</style>
        <div id="box"></div><iframe srcdoc="<!doctype html><style>html,body{margin:0;overflow:hidden}</style>"></iframe>"#,
    );
    install_active_screenshot_page(&mut ctx, "BID-BG", "TID-BG", "SID-BG", &fixture).await;
    set_screenshot_viewport(&mut ctx, "SID-BG", 16, 16, 1.0, 150).await;

    for (params, expected) in [
        (json!({"color": {"r":0,"g":0,"b":0,"a":0}}), [0, 0, 0, 0]),
        (
            json!({"color": {"r":255,"g":0,"b":0,"a":0.5}}),
            [255, 0, 0, 128],
        ),
        (
            json!({"color": {"r":-1,"g":300,"b":128,"a":2}}),
            [0, 255, 128, 255],
        ),
        (json!({}), [255; 4]),
    ] {
        ctx.process_async(json!({"id":151,"sessionId":"SID-BG",
            "method":"Emulation.setDefaultBackgroundColorOverride","params":params}))
            .await;
        ctx.expect_result(151, json!({}), Some("SID-BG"));
        ctx.process_async(json!({"id":152,"sessionId":"SID-BG","method":"Page.captureScreenshot"}))
            .await;
        let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 152));
        assert_eq!(decode_png_pixel(&png, 1, 8), expected);
        assert_eq!(
            decode_png_pixel(&png, 9, 1),
            expected,
            "a transparent child must reveal the top-level base"
        );
        assert_eq!(
            decode_png_pixel(&png, 1, 1),
            [0, 255, 0, 255],
            "author paint covers the base color"
        );
        ctx.process_async(
            json!({"id":156,"sessionId":"SID-BG","method":"Page.captureScreenshot",
            "params":{"format":"jpeg", "quality":100}}),
        )
        .await;
        let bytes = screenshot_bytes(&take_response_by_id(&mut ctx, 156));
        let jpeg = moli_image::decode_jpeg(&bytes).unwrap();
        let pixel = &jpeg.rgba[((12 * jpeg.width + 1) * 4) as usize..][..4];
        for channel in 0..3 {
            let composited =
                ((u16::from(expected[channel]) * u16::from(expected[3]) + 127) / 255) as u8;
            assert!(
                pixel[channel].abs_diff(composited) <= 2,
                "JPEG pixel {pixel:?}, RGBA base {expected:?}"
            );
        }
        assert_eq!(pixel[3], 255);
    }

    ctx.process_async(json!({"id":153,"sessionId":"SID-BG",
        "method":"Emulation.setDefaultBackgroundColorOverride",
        "params":{"color":{"r":255,"g":0,"b":0}}}))
        .await;
    ctx.expect_result(153, json!({}), Some("SID-BG"));
    ctx.process_async(json!({"id":157,"sessionId":"SID-BG",
        "method":"Emulation.setDefaultBackgroundColorOverride",
        "params":{"color":{"r":4294967296_u64,"g":0,"b":0}}}))
        .await;
    ctx.expect_error(157, -32602, "Color channels must be int32 values");
    ctx.install_navigation_fixture_for_session_owner(&fixture, Some("SID-BG"))
        .await;
    ctx.process_async(json!({"id":154,"sessionId":"SID-BG","method":"Page.captureScreenshot"}))
        .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 154));
    assert_eq!(
        decode_png_pixel(&png, 1, 8),
        [255, 0, 0, 255],
        "the target override survives navigation"
    );

    let css_background = screenshot_data_url("<style>html{background:blue}</style>");
    ctx.install_navigation_fixture_for_session_owner(&css_background, Some("SID-BG"))
        .await;
    ctx.process_async(json!({"id":155,"sessionId":"SID-BG","method":"Page.captureScreenshot"}))
        .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 155));
    assert_eq!(
        decode_png_pixel(&png, 1, 8),
        [0, 0, 255, 255],
        "the CSS canvas background takes precedence"
    );

    let translucent_css = screenshot_data_url("<style>html{background:rgba(0,0,255,.5)}</style>");
    ctx.install_navigation_fixture_for_session_owner(&translucent_css, Some("SID-BG"))
        .await;
    ctx.process_async(json!({"id":161,"sessionId":"SID-BG","method":"Page.captureScreenshot"}))
        .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 161));
    let pixel = decode_png_pixel(&png, 1, 8);
    assert!(
        pixel[0].abs_diff(127) <= 1 && pixel[2].abs_diff(128) <= 1,
        "{pixel:?}"
    );
    assert_eq!(
        [pixel[1], pixel[3]],
        [0, 255],
        "translucent CSS blends over the opaque emulated base"
    );

    // Blink clears the shared base color whenever a Page emulation handler is detached.
    ctx.process_async(json!({"id":158,"method":"Target.attachToTarget",
        "params":{"targetId":"TID-BG","flatten":true}}))
        .await;
    let attached = take_response_by_id(&mut ctx, 158)["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    ctx.process_async(json!({"id":159,"method":"Target.detachFromTarget",
        "params":{"sessionId":attached}}))
        .await;
    ctx.expect_result(159, json!({}), None);
    ctx.install_navigation_fixture_for_session_owner(&fixture, Some("SID-BG"))
        .await;
    ctx.process_async(json!({"id":160,"sessionId":"SID-BG","method":"Page.captureScreenshot"}))
        .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 160));
    assert_eq!(
        decode_png_pixel(&png, 1, 8),
        [255; 4],
        "detaching restores the default base color"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_uses_pending_renderer_page_command_residence() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-FENCE",
        "TID-SCREENSHOT-FENCE",
        "SID-SCREENSHOT-FENCE",
        "data:text/html,<style>html%7Bbackground-color%3Ablue%7D</style>",
    )
    .await;

    let params = Value::Null;
    let cmd = Cmd::for_test(
        Some(151),
        "Page.captureScreenshot",
        &params,
        Some("SID-SCREENSHOT-FENCE"),
        r#"{"id":151,"method":"Page.captureScreenshot","sessionId":"SID-SCREENSHOT-FENCE"}"#,
    );
    let PageCommandTaskStep::Pending(pending) = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .expect("Page.captureScreenshot should be handled by Page domain")
    else {
        panic!("captureScreenshot should use the pending renderer page-command lane");
    };

    let mut command_context = CommandDispatchContext::default();
    let PageCommandTaskStep::Complete(plan) = ({
        let completed = pending.wait().await;
        ctx.with_fixture(|conn| complete_finite(conn, completed, &mut command_context))
    }) else {
        panic!("captureScreenshot should complete after one renderer page command");
    };
    if let Some(predecessor) = command_context.take_renderer_output_predecessor() {
        ctx.route_direct_command_renderer_predecessor_for_test(predecessor)
            .await;
    }

    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    assert_png_dimensions(&screenshot_png_bytes(&out[0]), 1920, 1080);
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_rejects_completion_from_replaced_renderer_attachment() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-STALE",
        "TID-SCREENSHOT-STALE",
        "SID-SCREENSHOT-STALE",
        "data:text/html,<style>html%7Bbackground-color%3Ared%7D</style>",
    )
    .await;

    let params = Value::Null;
    let cmd = Cmd::for_test(
        Some(152),
        "Page.captureScreenshot",
        &params,
        Some("SID-SCREENSHOT-STALE"),
        r#"{"id":152,"method":"Page.captureScreenshot","sessionId":"SID-SCREENSHOT-STALE"}"#,
    );
    let PageCommandTaskStep::Pending(pending) = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .expect("Page.captureScreenshot should be handled by Page domain")
    else {
        panic!("captureScreenshot should use the pending renderer page-command lane");
    };

    let replacement = ctx
        .build_fixture_page("data:text/html,<style>html%7Bbackground-color%3Agreen%7D</style>")
        .await
        .expect("replacement page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(replacement))
    });

    let mut command_context = CommandDispatchContext::default();
    let PageCommandTaskStep::Complete(plan) = ({
        let completed = pending.wait().await;
        ctx.with_fixture(|conn| complete_finite(conn, completed, &mut command_context))
    }) else {
        panic!("stale captureScreenshot completion should settle as an error");
    };
    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    assert_eq!(out[0]["error"]["code"], json!(-32000));
    assert_eq!(
        out[0]["error"]["message"],
        json!(
            "Failed to capture page screenshot: capture screenshot completed for a stale renderer attachment"
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_rejects_window_surface_capture_explicitly() {
    let mut ctx = TestContext::new();
    ctx.process_async(json!({
        "id": 17,
        "method": "Page.captureScreenshot",
        "params": {"fromSurface": false}
    }))
    .await;
    ctx.expect_error(
        17,
        -32000,
        "Page.captureScreenshot option 'fromSurface' is not supported.",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_rejects_invalid_quality_and_clip() {
    let mut ctx = TestContext::new();
    for (id, params, expected) in [
        (
            16,
            json!({"quality": -1}),
            "Page.captureScreenshot quality must be between 0 and 100.",
        ),
        (
            18,
            json!({"quality": 101}),
            "Page.captureScreenshot quality must be between 0 and 100.",
        ),
        (
            19,
            json!({"clip": {"x": 0, "y": 0, "width": 0, "height": 1, "scale": 1}}),
            "Page.captureScreenshot clip must have a finite origin and positive finite width, height, and scale.",
        ),
        (
            20,
            json!({"clip": {"x": 1, "y": 0, "width": 0, "height": 0, "scale": 1}}),
            "Page.captureScreenshot clip must have a finite origin and positive finite width, height, and scale.",
        ),
        (
            21,
            json!({"clip": {"x": 0, "y": 0, "width": -1, "height": -1, "scale": 1}}),
            "Page.captureScreenshot clip must have a finite origin and positive finite width, height, and scale.",
        ),
        (
            22,
            json!({"clip": {"x": 0, "y": 0, "width": 0, "height": 0, "scale": 0}}),
            "Page.captureScreenshot clip must have a finite origin and positive finite width, height, and scale.",
        ),
        (
            23,
            json!({"clip": {"x": 0, "y": 0, "width": 0, "height": 0, "scale": 1}}),
            "Page.captureScreenshot clip must have a finite origin and positive finite width, height, and scale.",
        ),
    ] {
        ctx.process_async(json!({
            "id": id,
            "method": "Page.captureScreenshot",
            "params": params
        }))
        .await;
        ctx.expect_error(id, -32602, expected);
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_snapshot_returns_minimal_mhtml_for_loaded_page() {
    // Chromium source:
    // third_party/blink/web_tests/inspector-protocol/page/capture-snapshot.js
    let mut ctx = TestContext::new();
    let page_url = "data:text/html,<div id='x' class='container'><p>Text</p></div>";
    load_bc_with_target(&mut ctx, "BID-MHTML", "TID-MHTML", page_url);
    let page = ctx
        .build_fixture_page(page_url)
        .await
        .expect("page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(page))
    });

    ctx.process_async(json!({
        "id": 1110,
        "method": "Page.captureSnapshot"
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 1110);
    let data = response["result"]["data"]
        .as_str()
        .expect("mhtml data should be returned");
    assert!(data.contains("Content-Type: multipart/related;"));
    assert!(data.contains("Content-Transfer-Encoding: base64"));
    assert!(data.contains("Content-Location: data:text/html,"));
    let encoded_html = data
        .split("\r\n\r\n")
        .nth(2)
        .and_then(|part_body| part_body.split("\r\n--").next())
        .expect("mhtml html part body");
    let decoded_html = String::from_utf8(
        BASE64_STANDARD
            .decode(encoded_html)
            .expect("mhtml html part should be base64"),
    )
    .expect("mhtml html part should be utf-8");
    assert!(decoded_html.contains("<p>Text</p>"));

    ctx.process_async(json!({
        "id": 1111,
        "method": "Page.captureSnapshot",
        "params": { "format": "foo" }
    }))
    .await;
    ctx.expect_error(1111, -32000, "unsupported snapshot format.");
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_snapshot_dispatch_serializes_html_in_renderer_owner() {
    let mut ctx = TestContext::new();
    let page_url =
        "data:text/html,<!doctype html><html><body><main id='live'>renderer</main></body></html>";
    load_bc_with_target(&mut ctx, "BID-MHTML-LIVE", "TID-MHTML-LIVE", page_url);
    let page = ctx
        .build_fixture_page(page_url)
        .await
        .expect("page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(page))
    });

    let params = serde_json::Value::Null;
    let cmd = Cmd::for_test(
        Some(1120),
        "Page.captureSnapshot",
        &params,
        None,
        r#"{"id":1120,"method":"Page.captureSnapshot"}"#,
    );
    let step = ctx
        .with_fixture(|conn| {
            try_start_page_command_dispatch(conn, &cmd, &mut CommandDispatchContext::default())
        })
        .expect("Page.captureSnapshot should be handled by Page domain");
    let PageCommandTaskStep::Pending(pending) = step else {
        panic!("Page.captureSnapshot should serialize HTML with a renderer page command");
    };

    let mut command_context = CommandDispatchContext::default();
    let step = {
        let completed = pending.wait().await;
        ctx.with_fixture(|conn| complete_finite(conn, completed, &mut command_context))
    };
    let PageCommandTaskStep::Complete(plan) = step else {
        panic!("Page.captureSnapshot serialize command should complete in one pending step");
    };

    let mut out = Vec::new();
    plan.emit_into(&mut out, cmd.id, cmd.session_id);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["id"], json!(1120));
    let data = out[0]["result"]["data"]
        .as_str()
        .expect("mhtml data should be returned");
    let encoded_html = data
        .split("\r\n\r\n")
        .nth(2)
        .and_then(|part_body| part_body.split("\r\n--").next())
        .expect("mhtml html part body");
    let decoded_html = String::from_utf8(
        BASE64_STANDARD
            .decode(encoded_html)
            .expect("mhtml html part should be base64"),
    )
    .expect("mhtml html part should be utf-8");
    assert!(decoded_html.contains("<main id=\"live\">renderer</main>"));
}
#[test]
fn mhtml_snapshot_base64_encodes_html_and_sanitizes_header_url() {
    let html = "<main>----MultipartBoundary--moli</main>";
    let mhtml =
        super::build_mhtml_snapshot("https://example.test/page\r\nInjected-Header: yes", html);
    assert!(mhtml.contains("Content-Transfer-Encoding: base64"));
    assert!(mhtml.contains(&BASE64_STANDARD.encode(html)));
    assert!(!mhtml.contains("\r\nInjected-Header: yes"));
    assert!(!mhtml.contains(html));
}
#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_returns_base64_pdf_without_publishing_interactive_geometry() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-BASE64",
        "TID-PDF-BASE64",
        "SID-PDF-BASE64",
        "data:text/html,<style>html,body%7Bmargin%3A0%7Dmain%7Bwidth%3A40px%7D@media print%7Bmain%7Bwidth%3A80px%7D%7D</style><main>pdf</main>",
    )
    .await;
    let query = json!({
        "id": 1111,
        "method": "Runtime.evaluate",
        "sessionId": "SID-PDF-BASE64",
        "params": {"expression": "document.querySelector('main').getBoundingClientRect().width"}
    });
    ctx.process_async(json!({
        "id": 1112,
        "method": "Page.printToPDF",
        "sessionId": "SID-PDF-BASE64"
    }))
    .await;
    let pdf = screenshot_bytes(&take_response_by_id(&mut ctx, 1112));
    assert!(pdf.starts_with(b"%PDF-1.7"));
    assert!(pdf.ends_with(b"%%EOF\n"));
    let document = lopdf::Document::load_mem(&pdf).unwrap();
    assert_eq!(document.extract_text(&[1]).unwrap().trim(), "pdf");
    assert!(document.objects.values().any(|object| {
        object
            .as_dict()
            .is_ok_and(|dict| dict.has(b"FontFile2") || dict.has(b"FontFile3"))
    }));

    // Printing a cold page must not publish its print-media geometry.
    ctx.process_async(json!({
        "id":1113,"method":"Runtime.evaluate","sessionId":"SID-PDF-BASE64",
        "params":{"expression":"document.querySelector('main').style.width='60px'"}
    }))
    .await;
    take_response_by_id(&mut ctx, 1113);
    ctx.process_async(query.clone()).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 1111)["result"]["result"]["value"],
        60
    );

    // Printing a warm page must also leave its previous screen geometry alone.
    ctx.process_async(json!({
        "id":1113,"method":"Runtime.evaluate","sessionId":"SID-PDF-BASE64",
        "params":{"expression":"document.querySelector('main').style.width='100px'"}
    }))
    .await;
    take_response_by_id(&mut ctx, 1113);
    ctx.process_async(json!({"id":1112,"method":"Page.printToPDF","sessionId":"SID-PDF-BASE64"}))
        .await;
    assert!(screenshot_bytes(&take_response_by_id(&mut ctx, 1112)).starts_with(b"%PDF-1.7"));
    ctx.process_async(query.clone()).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 1111)["result"]["result"]["value"],
        60
    );
    ctx.capture_fixture_layout(Some("SID-PDF-BASE64")).await;
    ctx.process_async(query).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 1111)["result"]["result"]["value"],
        100
    );
}
#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_return_as_stream_reads_through_io_domain() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-STREAM",
        "TID-PDF-STREAM",
        "SID-PDF-STREAM",
        "data:text/html,<style>html,body%7Bmargin%3A0%7D</style><main>stream</main>",
    )
    .await;
    ctx.process_async(json!({
        "id": 1113,
        "method": "Page.printToPDF",
        "sessionId": "SID-PDF-STREAM",
        "params": { "transferMode": "ReturnAsStream" }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 1113);
    assert_eq!(response["result"]["data"], json!(""));
    let handle = response["result"]["stream"]
        .as_str()
        .expect("printToPDF stream handle")
        .to_owned();

    ctx.process_async(json!({
        "id": 1114,
        "method": "IO.read",
        "sessionId": "SID-PDF-STREAM",
        "params": { "handle": handle.clone() }
    }))
    .await;
    let read = take_response_by_id(&mut ctx, 1114);
    assert_eq!(read["result"]["base64Encoded"], json!(true));
    assert_eq!(read["result"]["eof"], json!(true));
    let pdf = BASE64_STANDARD
        .decode(read["result"]["data"].as_str().expect("IO.read data"))
        .expect("IO.read PDF should be base64");
    assert!(pdf.starts_with(b"%PDF-1.7"));
    assert!(pdf.ends_with(b"%%EOF\n"));

    ctx.process_async(json!({
        "id": 1116,
        "method": "IO.close",
        "sessionId": "SID-PDF-STREAM",
        "params": { "handle": handle }
    }))
    .await;
    assert_eq!(take_response_by_id(&mut ctx, 1116)["result"], json!({}));
}
#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_rejects_tiny_page_with_default_margins() {
    // Chromium source:
    // components/headless/test/data/protocol/shared/print-to-pdf-tiny-page.js
    let mut ctx = TestContext::new();
    ctx.process_async(json!({
        "id": 1115,
        "method": "Page.printToPDF",
        "params": { "paperWidth": 0.1, "paperHeight": 0.1 }
    }))
    .await;
    ctx.expect_error(
        1115,
        -32602,
        "invalid print parameters: printable area is empty",
    );
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_uses_emulated_device_metrics() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-EMU",
        "TID-SCREENSHOT-EMU",
        "SID-SCREENSHOT-EMU",
        "data:text/html,<style>html%7Bbackground-color%3Argb(0,255,0)%7D</style>",
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-EMU", 800, 600, 2.0, 111).await;

    ctx.process_async(json!({
        "id": 112,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-EMU"
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 112);
    assert_png_dimensions(&screenshot_png_bytes(&response), 1600, 1200);
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_targets_loaded_background_owner_without_activation() {
    let mut ctx = TestContext::new();
    let background = PageTargetHost::with_url(
        "TID-background".to_owned(),
        Some("SID-background".to_owned()),
        "about:blank".to_owned(),
    );

    let mut bc = BrowserContext::new("BID-screenshot-background".to_owned());
    bc.set_active_target_id("TID-active".to_owned());
    bc.attach_active_session("SID-active".to_owned());
    bc.insert_page_target_host(background);
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.install_navigation_fixture_for_session_owner(
        "data:text/html,<title>Background Screenshot</title><main>background</main>",
        Some("SID-background"),
    )
    .await;
    ctx.wait_until_scheduler_state("background screenshot fixture load", |conn| {
        conn.renderer_document_lifecycle_authoritative_state_for_session_owner(Some(
            "SID-background",
        ))
        .is_some_and(|(_, snapshot)| snapshot.load.is_some())
    })
    .await;
    ctx.sent.clear();
    {
        let fixture_value = Some(EmulatedDeviceMetrics {
            width: 320,
            height: 240,
            view: None,
            outer_width: 320,
            outer_height: 240,
            device_scale_factor: 2.0,
            screen_width: 320,
            screen_height: 240,
            screen_avail_height: 240,

            window_x: 0,
            window_y: 0,
            screen_orientation: Default::default(),
        });
        ctx.with_fixture(|conn| {
            conn.browser_context
                .as_mut()
                .expect("browser context")
                .background_target_mut("TID-background")
                .expect("background target must exist")
                .effective_emulation_state
                .emulated_device_metrics = fixture_value;
        });
    }

    ctx.process_async(json!({
        "id": 114,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-background"
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 114);
    assert_png_dimensions(&screenshot_png_bytes(&response), 1920, 1080);
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .and_then(|browser_context| browser_context.active_target_id()),
            Some("TID-active"),
            "background Page.captureScreenshot should not activate the target"
        )
    });
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_targets_inactive_loaded_owner_without_activation() {
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-active",
        "TID-active",
        "SID-active",
        "about:blank",
    );
    let page = ctx
        .build_fixture_page(
            "data:text/html,<title>Inactive Screenshot</title><main>inactive</main>",
        )
        .await
        .expect("inactive page should load");
    let mut inactive = BrowserContext::new("BID-inactive-screenshot".to_owned());
    inactive.set_active_target_id("TID-inactive".to_owned());
    inactive.attach_active_session("SID-inactive".to_owned());
    inactive
        .active_page_target_mut()
        .effective_emulation_state
        .emulated_device_metrics = Some(EmulatedDeviceMetrics {
        width: 500,
        height: 300,
        view: None,
        outer_width: 500,
        outer_height: 300,
        device_scale_factor: 1.5,
        screen_width: 500,
        screen_height: 300,
        screen_avail_height: 300,

        window_x: 0,
        window_y: 0,
        screen_orientation: Default::default(),
    });
    inactive.replace_loaded_page(Some(page));
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(inactive));

    ctx.process_async(json!({
        "id": 115,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-inactive"
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 115);
    assert_png_dimensions(&screenshot_png_bytes(&response), 1920, 1080);
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .map(|browser_context| browser_context.id.as_str()),
            Some("BID-active"),
            "inactive Page.captureScreenshot should not activate its browser context"
        )
    });
}
#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_clip_uses_page_coordinates_scale_and_live_dpr() {
    let mut ctx = TestContext::new();
    let url = screenshot_data_url(
        "<!doctype html><style>html,body{margin:0;background:rgb(255,0,0)}#target{position:absolute;left:10px;top:20px;width:30px;height:20px;background:rgb(0,255,0)}</style><div id=target></div>",
    );
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-CLIP",
        "TID-SCREENSHOT-CLIP",
        "SID-SCREENSHOT-CLIP",
        &url,
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-CLIP", 40, 30, 2.0, 116).await;
    ctx.process_async(json!({
        "id": 113,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-CLIP",
        "params": {
            "captureBeyondViewport": true,
            "optimizeForSpeed": true,
            "clip": {
                "x": 10,
                "y": 20,
                "width": 30,
                "height": 20,
                "scale": 0.5
            }
        }
    }))
    .await;
    let response = take_response_by_id(&mut ctx, 113);
    let png = screenshot_png_bytes(&response);
    assert_png_dimensions(&png, 30, 20);
    assert_eq!(decode_png_pixel(&png, 15, 10), [0, 255, 0, 255]);
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_screenshot_beyond_viewport_uses_real_document_extent() {
    let mut ctx = TestContext::new();
    let url = screenshot_data_url(
        "<!doctype html><style>html,body{margin:0}.top,.bottom{width:20px;height:20px}.top{background:red}.bottom{background:lime}</style><div class=top></div><div class=bottom></div>",
    );
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-FULL",
        "TID-SCREENSHOT-FULL",
        "SID-SCREENSHOT-FULL",
        &url,
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-FULL", 20, 20, 2.0, 117).await;
    ctx.process_async(json!({
        "id": 118,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-FULL",
        "params": {
            "captureBeyondViewport": true,
            "optimizeForSpeed": true
        }
    }))
    .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 118));
    assert_png_dimensions(&png, 40, 80);
    assert_eq!(decode_png_pixel(&png, 20, 10), [255, 0, 0, 255]);
    assert_eq!(decode_png_pixel(&png, 20, 60), [0, 255, 0, 255]);
}

#[tokio::test(flavor = "multi_thread")]
async fn devtools_node_screenshot_chain_uses_real_box_and_layout_metrics() {
    let mut ctx = TestContext::new();
    let url = screenshot_data_url(
        "<!doctype html><style>html,body{margin:0;background:red;height:120px}#target{position:absolute;left:7px;top:45px;width:13px;height:9px;background:lime}</style><div id=target></div>",
    );
    install_active_screenshot_page(
        &mut ctx,
        "BID-SCREENSHOT-NODE",
        "TID-SCREENSHOT-NODE",
        "SID-SCREENSHOT-NODE",
        &url,
    )
    .await;
    set_screenshot_viewport(&mut ctx, "SID-SCREENSHOT-NODE", 40, 30, 1.0, 119).await;

    ctx.process_async(json!({
        "id": 120,
        "method": "Runtime.evaluate",
        "sessionId": "SID-SCREENSHOT-NODE",
        "params": {"expression": "window.scrollTo(0, 30)"}
    }))
    .await;
    take_response_by_id(&mut ctx, 120);

    ctx.process_async(json!({
        "id": 121,
        "method": "DOM.getDocument",
        "sessionId": "SID-SCREENSHOT-NODE"
    }))
    .await;
    let document = take_response_by_id(&mut ctx, 121);
    let root_id = document["result"]["root"]["nodeId"]
        .as_u64()
        .expect("DOM.getDocument root nodeId");
    ctx.process_async(json!({
        "id": 122,
        "method": "DOM.querySelector",
        "sessionId": "SID-SCREENSHOT-NODE",
        "params": {"nodeId": root_id, "selector": "#target"}
    }))
    .await;
    let node_id = take_response_by_id(&mut ctx, 122)["result"]["nodeId"]
        .as_u64()
        .expect("DOM.querySelector target nodeId");

    ctx.capture_fixture_layout(Some("SID-SCREENSHOT-NODE"))
        .await;
    ctx.process_async(json!({
        "id": 123,
        "method": "DOM.getBoxModel",
        "sessionId": "SID-SCREENSHOT-NODE",
        "params": {"nodeId": node_id}
    }))
    .await;
    let model = take_response_by_id(&mut ctx, 123);
    let border = model["result"]["model"]["border"]
        .as_array()
        .expect("DOM.getBoxModel border quad");
    let viewport_x = border[0].as_f64().expect("border x");
    let viewport_y = border[1].as_f64().expect("border y");
    let width = border[2].as_f64().expect("border right") - viewport_x;
    let height = border[5].as_f64().expect("border bottom") - viewport_y;

    ctx.process_async(json!({
        "id": 124,
        "method": "Page.getLayoutMetrics",
        "sessionId": "SID-SCREENSHOT-NODE"
    }))
    .await;
    let metrics = take_response_by_id(&mut ctx, 124);
    let page_x = metrics["result"]["layoutViewport"]["pageX"]
        .as_f64()
        .expect("layout viewport pageX");
    let page_y = metrics["result"]["layoutViewport"]["pageY"]
        .as_f64()
        .expect("layout viewport pageY");

    // This is the same chain used by the Chromium DevTools frontend for
    // "Capture node screenshot": viewport box quad + live scroll offset ->
    // Page.captureScreenshot document-coordinate clip.
    ctx.process_async(json!({
        "id": 125,
        "method": "Page.captureScreenshot",
        "sessionId": "SID-SCREENSHOT-NODE",
        "params": {
            "captureBeyondViewport": true,
            "clip": {
                "x": viewport_x + page_x,
                "y": viewport_y + page_y,
                "width": width,
                "height": height,
                "scale": 1
            }
        }
    }))
    .await;
    let png = screenshot_png_bytes(&take_response_by_id(&mut ctx, 125));
    assert_png_dimensions(&png, 13, 9);
    assert_eq!(decode_png_pixel(&png, 6, 4), [0, 255, 0, 255]);
}

#[tokio::test(flavor = "multi_thread")]
async fn blurred_vision_uses_the_full_raster_scale_and_clip_neighborhood() {
    let mut ctx = TestContext::new();
    let session = "SID-VISION-CLIP";
    let fixture = screenshot_data_url(
        r#"<!doctype html>
        <style>
          html, body { margin: 0; background: #060707; overflow: hidden }
          div { position: absolute; width: 100px; height: 200px; background: white }
        </style><div></div>"#,
    );
    install_active_screenshot_page(&mut ctx, "BID-VISION", "TID-VISION", session, &fixture).await;
    set_screenshot_viewport(&mut ctx, session, 200, 200, 2.0, 150).await;
    ctx.process_async(json!({
        "id": 151, "sessionId": session,
        "method": "Emulation.setEmulatedVisionDeficiency",
        "params": {"type": "blurredVision"}
    }))
    .await;
    ctx.expect_result(151, json!({}), Some(session));

    let mut captures = Vec::new();
    for (id, params) in [
        (152, json!({})),
        (
            153,
            json!({"clip": {"x": 0, "y": 0, "width": 200, "height": 200, "scale": 1}}),
        ),
        (
            154,
            json!({"clip": {"x": 100, "y": 0, "width": 100, "height": 200, "scale": 1}}),
        ),
    ] {
        ctx.process_and_wait_for_response_async(json!({
            "id": id, "sessionId": session, "method": "Page.captureScreenshot", "params": params
        }))
        .await;
        captures.push(screenshot_png_bytes(&take_response_by_id(&mut ctx, id)));
    }
    let [viewport, equivalent_clip, half_clip] = captures.as_slice() else {
        unreachable!();
    };
    assert_png_dimensions(viewport, 400, 400);
    assert_png_dimensions(half_clip, 200, 400);
    assert_eq!(viewport, equivalent_clip);
    let boundary = decode_png_pixel(viewport, 200, 200);
    assert!(boundary[0] > 0 && boundary[0] < 255, "{boundary:?}");
    assert_eq!(decode_png_pixel(half_clip, 0, 200), boundary);
    assert_eq!(decode_png_pixel(half_clip, 199, 200), [6, 7, 7, 255]);

    ctx.process_async(json!({
        "id": 155, "sessionId": session, "method": "Emulation.setDeviceMetricsOverride",
        "params": {
            "width": 200, "height": 200, "deviceScaleFactor": 1, "mobile": false,
            "viewport": {"x": 100, "y": 0, "width": 100, "height": 200, "scale": 1}
        }
    }))
    .await;
    ctx.expect_result(155, json!({}), Some(session));
    ctx.process_and_wait_for_response_async(json!({
        "id": 156, "sessionId": session, "method": "Page.captureScreenshot"
    }))
    .await;
    let transformed = screenshot_png_bytes(&take_response_by_id(&mut ctx, 156));
    ctx.process_and_wait_for_response_async(json!({
        "id": 157, "sessionId": session, "method": "Page.captureScreenshot",
        "params": {"clip": {"x": 100, "y": 0, "width": 100, "height": 200, "scale": 1}}
    }))
    .await;
    let half_clip = screenshot_png_bytes(&take_response_by_id(&mut ctx, 157));
    let boundary = decode_png_pixel(&half_clip, 0, 100);
    assert!(boundary[0] > 0 && boundary[0] < 255, "{boundary:?}");
    assert_eq!(decode_png_pixel(&transformed, 0, 100), boundary);
}

async fn install_active_screenshot_page(
    ctx: &mut TestContext,
    browser_context_id: &str,
    target_id: &str,
    session_id: &str,
    url: &str,
) {
    load_bc_with_session(ctx, browser_context_id, target_id, session_id, url);
    ctx.install_navigation_fixture_for_session_owner(url, Some(session_id))
        .await;
    wait_until_renderer_document_load(ctx, Some(session_id), target_id, LOADER_ID).await;
    ctx.sent.clear();
}

async fn set_screenshot_viewport(
    ctx: &mut TestContext,
    session_id: &str,
    width: u32,
    height: u32,
    device_scale_factor: f64,
    command_id: u64,
) {
    ctx.process_async(json!({
        "id": command_id,
        "method": "Emulation.setDeviceMetricsOverride",
        "sessionId": session_id,
        "params": {
            "width": width,
            "height": height,
            "deviceScaleFactor": device_scale_factor,
            "mobile": false
        }
    }))
    .await;
    take_response_by_id(ctx, command_id);
}

fn screenshot_png_bytes(response: &Value) -> Vec<u8> {
    screenshot_bytes(response)
}

fn screenshot_bytes(response: &Value) -> Vec<u8> {
    let data = response["result"]["data"]
        .as_str()
        .expect("captureScreenshot should return base64 data");
    BASE64_STANDARD
        .decode(data)
        .expect("captureScreenshot data should be standard base64")
}

fn assert_png_dimensions(bytes: &[u8], width: u32, height: u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&bytes[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), width);
    assert_eq!(
        u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
        height
    );
}

fn decode_png_pixel(bytes: &[u8], x: u32, y: u32) -> [u8; 4] {
    let image = moli_image::decode_png(bytes)
        .expect("captureScreenshot PNG should decode through moli-image");
    assert!(x < image.width && y < image.height);
    let offset = ((y * image.width + x) * 4) as usize;
    image.rgba[offset..offset + 4]
        .try_into()
        .expect("one decoded RGBA pixel")
}

fn screenshot_data_url(html: &str) -> String {
    format!(
        "data:text/html,{}",
        percent_encoding::percent_encode(html.as_bytes(), percent_encoding::NON_ALPHANUMERIC)
    )
}
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics_initializes_layout_and_reuses_content_until_capture() {
    let mut ctx = TestContext::new();
    let session = "SID-COLD-METRICS";
    install_active_screenshot_page(
        &mut ctx,
        "BID-COLD-METRICS",
        "TID-COLD-METRICS",
        session,
        &screenshot_data_url("<!doctype html><style>html,body{margin:0}main{width:80px;height:900px;background:rgb(20,30,40)}</style><main></main>"),
    ).await;
    set_screenshot_viewport(&mut ctx, session, 320, 240, 1.0, 120).await;

    ctx.process_async(json!({"id":121,"method":"Page.getLayoutMetrics","sessionId":session}))
        .await;
    let response = take_response_by_id(&mut ctx, 121);
    let result = &response["result"];
    assert_eq!(result["layoutViewport"]["clientWidth"], 320, "{response}");
    assert_eq!(result["layoutViewport"]["clientHeight"], 240);
    assert_eq!(result["visualViewport"]["pageX"], 0.0);
    assert_eq!(result["visualViewport"]["pageY"], 0.0);
    assert_eq!(result["visualViewport"]["scale"], 1.0);
    assert_eq!(
        result["cssContentSize"],
        json!({"x":0,"y":0,"width":320.0,"height":900.0})
    );

    let geometry = json!({
        "id":122,"method":"Runtime.evaluate","sessionId":session,
        "params":{"expression":"document.querySelector('main').getBoundingClientRect().width"}
    });
    ctx.process_async(geometry.clone()).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 122)["result"]["result"]["value"],
        80
    );

    // A viewport capture still uses the caller's explicit clip.
    ctx.process_async(json!({
        "id":123,"method":"Page.captureScreenshot","sessionId":session,
        "params":{"format":"png","clip":{
            "x":result["visualViewport"]["pageX"],
            "y":result["visualViewport"]["pageY"],
            "width":320,"height":240,"scale":result["visualViewport"]["scale"]
        }}
    }))
    .await;
    let png = screenshot_bytes(&take_response_by_id(&mut ctx, 123));
    assert_png_dimensions(&png, 320, 240);
    assert_eq!(decode_png_pixel(&png, 20, 20), [20, 30, 40, 255]);
    ctx.process_async(geometry).await;
    assert_eq!(
        take_response_by_id(&mut ctx, 122)["result"]["result"]["value"],
        80
    );

    ctx.process_async(json!({"id":124,"method":"Page.getLayoutMetrics","sessionId":session}))
        .await;
    let published = take_response_by_id(&mut ctx, 124);
    assert_eq!(published["result"]["contentSize"]["height"], 900.0);

    // The viewport and scroll offset stay live even when the content extent
    // still belongs to an older published frame.
    ctx.process_async(json!({
        "id":125,"method":"Runtime.evaluate","sessionId":session,
        "params":{"expression":"window.scrollTo(0,100);document.querySelector('main').style.height='1600px'"}
    })).await;
    take_response_by_id(&mut ctx, 125);
    set_screenshot_viewport(&mut ctx, session, 400, 300, 2.0, 126).await;
    ctx.process_async(json!({"id":127,"method":"Page.getLayoutMetrics","sessionId":session}))
        .await;
    let live = take_response_by_id(&mut ctx, 127);
    assert_eq!(live["result"]["layoutViewport"]["clientWidth"], 400);
    assert_eq!(live["result"]["layoutViewport"]["clientHeight"], 300);
    assert_eq!(live["result"]["visualViewport"]["pageY"], 100.0);
    assert_eq!(live["result"]["visualViewport"]["scale"], 2.0);
    assert_eq!(live["result"]["contentSize"]["height"], 900.0);
    assert_eq!(live["result"]["contentSize"]["width"], 320.0);
    ctx.capture_fixture_layout(Some(session)).await;
    ctx.process_async(json!({"id":128,"method":"Page.getLayoutMetrics","sessionId":session}))
        .await;
    let refreshed = take_response_by_id(&mut ctx, 128);
    assert_eq!(refreshed["result"]["cssContentSize"]["height"], 1600.0);
    assert_eq!(refreshed["result"]["cssContentSize"]["width"], 400.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn full_page_clip_from_dom_initialized_layout_preserves_capture_semantics() {
    for (dpr, scale, beyond, width, height) in [
        (1.0, 1.0, false, 320, 900),
        (2.0, 1.0, false, 640, 1800),
        (2.0, 0.5, true, 320, 900),
    ] {
        let mut ctx = TestContext::new();
        let session = "SID-COLD-FULL-SCREENSHOT";
        install_active_screenshot_page(
            &mut ctx,
            "BID-COLD-FULL-SCREENSHOT",
            "TID-COLD-FULL-SCREENSHOT",
            session,
            &screenshot_data_url("<!doctype html><style>html,body{margin:0}main{width:80px;height:900px;background:rgb(20,30,40)}</style><main></main>"),
        ).await;
        set_screenshot_viewport(&mut ctx, session, 320, 240, dpr, 120).await;

        let geometry = json!({
            "id":121,"method":"Runtime.evaluate","sessionId":session,
            "params":{
                "expression":"[document.documentElement.clientWidth,document.documentElement.clientHeight,document.querySelector('main').getBoundingClientRect().width]",
                "returnByValue":true
            }
        });

        // Empty clips are invalid both before and after layout publication.
        let empty_capture = json!({
            "id":122,"method":"Page.captureScreenshot","sessionId":session,
            "params":{"format":"png","captureBeyondViewport":beyond,
                "clip":{"x":0,"y":0,"width":0,"height":0,"scale":scale}}
        });
        ctx.process_async(empty_capture.clone()).await;
        let cold_error = take_response_by_id(&mut ctx, 122);
        assert_eq!(cold_error["error"]["code"], -32602, "{cold_error}");

        ctx.process_async(geometry.clone()).await;
        assert_eq!(
            take_response_by_id(&mut ctx, 121)["result"]["result"]["value"],
            json!([320, 240, 80])
        );

        ctx.process_async(json!({
            "id":123,"method":"Page.getLayoutMetrics","sessionId":session
        }))
        .await;
        let initial = take_response_by_id(&mut ctx, 123);
        let mut clip = initial["result"]["cssContentSize"].clone();
        assert_eq!(clip, json!({"x":0,"y":0,"width":320.0,"height":900.0}));
        clip["scale"] = json!(scale);

        // Rejected clips leave the already published geometry unchanged.
        // The caller supplies the actual content extent to the screenshot.
        ctx.process_async(geometry.clone()).await;
        assert_eq!(
            take_response_by_id(&mut ctx, 121)["result"]["result"]["value"],
            json!([320, 240, 80])
        );
        ctx.process_async(json!({
            "id":122,"method":"Page.captureScreenshot","sessionId":session,
            "params":{"format":"png","captureBeyondViewport":beyond,"clip":clip}
        }))
        .await;
        let png = screenshot_bytes(&take_response_by_id(&mut ctx, 122));
        assert_png_dimensions(&png, width, height);
        assert_eq!(decode_png_pixel(&png, 10, 10), [20, 30, 40, 255]);

        ctx.process_async(geometry).await;
        assert_eq!(
            take_response_by_id(&mut ctx, 121)["result"]["result"]["value"][2],
            80
        );
        ctx.process_async(json!({
            "id":123,"method":"Page.getLayoutMetrics","sessionId":session
        }))
        .await;
        let published = take_response_by_id(&mut ctx, 123);
        assert_eq!(published["result"]["contentSize"]["height"], 900.0);

        ctx.process_async(empty_capture).await;
        let rejected = take_response_by_id(&mut ctx, 122);
        assert_eq!(rejected["error"], cold_error["error"]);

        let mut full_clip = published["result"]["cssContentSize"].clone();
        full_clip["scale"] = json!(scale);
        ctx.process_async(json!({
            "id":124,"method":"Page.captureScreenshot","sessionId":session,
            "params":{"captureBeyondViewport":true,"clip":full_clip}
        }))
        .await;
        let full = screenshot_bytes(&take_response_by_id(&mut ctx, 124));
        let full_height = (900.0 * dpr * scale) as u32;
        assert_png_dimensions(&full, width, full_height);
        assert_eq!(
            decode_png_pixel(&full, 10, full_height - 10),
            [20, 30, 40, 255]
        );
    }
}

/// cdp.page: getLayoutMetrics – initializes an actual blank document
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-9",
        "FID-000000000X",
        "SID-BLANK-METRICS",
        "about:blank",
    )
    .await;
    ctx.process_async(
        json!({"id": 12, "method": "Page.getLayoutMetrics", "sessionId": "SID-BLANK-METRICS"}),
    )
    .await;
    let msg = ctx.take_one();
    let r = &msg["result"];
    assert_eq!(r["layoutViewport"]["clientWidth"], 1920);
    assert_eq!(r["layoutViewport"]["clientHeight"], 1080);
    assert_eq!(r["contentSize"]["width"], 1920.0);
    assert_eq!(r["contentSize"]["height"], 1080.0);
}
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics_without_live_page_does_not_fabricate_content_size() {
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-LIVE-METRICS",
        "TID-LIVE-METRICS",
        "SID-LIVE-METRICS",
        "about:blank",
    );

    ctx.process_async(json!({
        "id": 120,
        "method": "Emulation.setDeviceMetricsOverride",
        "sessionId": "SID-LIVE-METRICS",
        "params": {
            "width": 800,
            "height": 600,
            "deviceScaleFactor": 1,
            "screenWidth": 800,
            "screenHeight": 600,
            "mobile": false
        }
    }))
    .await;
    ctx.expect_result(120, json!({}), Some("SID-LIVE-METRICS"));

    ctx.process_async(json!({
        "id": 122,
        "method": "Page.getLayoutMetrics",
        "sessionId": "SID-LIVE-METRICS",
    }))
    .await;
    let metrics = take_response_by_id(&mut ctx, 122);
    assert_eq!(metrics["error"]["code"], -32000, "{metrics}");
    assert_eq!(metrics["error"]["message"], "NoDocumentLoaded");
}
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics_queries_live_renderer_for_loaded_pages() {
    let mut ctx = TestContext::new();
    load_bc_with_session(
        &mut ctx,
        "BID-PENDING-LAYOUT-METRICS",
        "TID-PENDING-LAYOUT-METRICS",
        "SID-PENDING-LAYOUT-METRICS",
        "about:blank",
    );
    let page_url = "data:text/html,<html style='width:2300px;height:1500px'><body style='margin:0;width:2300px;height:1500px'><div style='width:2300px;height:1500px'></div></body></html>";
    let page = ctx
        .build_fixture_page(page_url)
        .await
        .expect("page should load");
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(page))
    });

    ctx.process_async(json!({
        "id": 125,
        "method": "Page.getLayoutMetrics",
        "sessionId": "SID-PENDING-LAYOUT-METRICS"
    }))
    .await;
    let metrics = take_response_by_id(&mut ctx, 125);
    assert_eq!(
        metrics["sessionId"],
        json!("SID-PENDING-LAYOUT-METRICS"),
        "response should stay scoped to the session"
    );
    assert_eq!(
        metrics["result"]["contentSize"],
        json!({ "x": 0, "y": 0, "width": 2300.0, "height": 1500.0 }),
        "content size should come from a one-shot live layout: {metrics:?}"
    );
}
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics_targets_loaded_background_owner_without_activation() {
    let mut ctx = TestContext::new();
    let page_url = "data:text/html,<html style='width:2300px;height:1700px'><body style='margin:0;width:2300px;height:1700px'><div style='width:2300px;height:1700px'></div></body></html>";
    let background = PageTargetHost::with_url(
        "TID-background".to_owned(),
        Some("SID-background".to_owned()),
        "about:blank".to_owned(),
    );

    let mut bc = BrowserContext::new("BID-1".to_owned());
    bc.set_active_target_id("TID-active".to_owned());
    bc.attach_active_session("SID-active".to_owned());
    bc.set_committed_url_for_test("data:text/html,<body>active</body>".to_owned());
    bc.insert_page_target_host(background);
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.install_navigation_fixture_for_session_owner(page_url, Some("SID-background"))
        .await;
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 121,
        "method": "Emulation.setDeviceMetricsOverride",
        "sessionId": "SID-background",
        "params": {
            "width": 640,
            "height": 480,
            "deviceScaleFactor": 1.5,
            "screenWidth": 640,
            "screenHeight": 480,
            "mobile": false
        }
    }))
    .await;
    ctx.expect_result(121, json!({}), Some("SID-background"));

    ctx.process_async(json!({
        "id": 123,
        "method": "Page.getLayoutMetrics",
        "sessionId": "SID-background"
    }))
    .await;
    let metrics = take_response_by_id(&mut ctx, 123);
    let result = &metrics["result"];
    assert_eq!(result["visualViewport"]["scale"], json!(1.5));
    assert_eq!(
        result["contentSize"],
        json!({ "x": 0, "y": 0, "width": 2300.0, "height": 1700.0 }),
        "content size should come from the background owner's live document"
    );
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .and_then(|browser_context| browser_context.active_target_id()),
            Some("TID-active"),
            "background Page.getLayoutMetrics should not activate the target"
        )
    });
}
#[tokio::test(flavor = "multi_thread")]
async fn get_layout_metrics_targets_inactive_loaded_owner_without_activation() {
    let mut ctx = TestContext::new();
    let page_url = "data:text/html,<html style='width:2100px;height:1600px'><body style='margin:0;width:2100px;height:1600px'><div style='width:2100px;height:1600px'></div></body></html>";
    let mut inactive = BrowserContext::new("BID-inactive".to_owned());
    inactive.set_active_target_id("TID-inactive".to_owned());
    inactive.attach_active_session("SID-inactive".to_owned());
    inactive.set_committed_url_for_test("about:blank".to_owned());
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(inactive));
    ctx.install_navigation_fixture_for_session_owner(page_url, Some("SID-inactive"))
        .await;
    ctx.sent.clear();

    ctx.process_async(json!({
        "id": 121,
        "method": "Emulation.setDeviceMetricsOverride",
        "sessionId": "SID-inactive",
        "params": {
            "width": 700,
            "height": 500,
            "deviceScaleFactor": 2.0,
            "screenWidth": 700,
            "screenHeight": 500,
            "mobile": false
        }
    }))
    .await;
    ctx.expect_result(121, json!({}), Some("SID-inactive"));

    ctx.process_async(json!({
        "id": 124,
        "method": "Page.getLayoutMetrics",
        "sessionId": "SID-inactive"
    }))
    .await;
    let metrics = take_response_by_id(&mut ctx, 124);
    let result = &metrics["result"];
    assert_eq!(result["visualViewport"]["scale"], json!(2.0));
    assert_eq!(
        result["contentSize"],
        json!({ "x": 0, "y": 0, "width": 2100.0, "height": 1600.0 }),
        "content size should come from the inactive owner's live document"
    );
    ctx.with_fixture(|conn| {
        assert!(
            conn.browser_context.is_none(),
            "inactive Page.getLayoutMetrics should not activate its browser context"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_respects_css_page_geometry_and_forced_breaks() {
    let html = r##"<!doctype html><style>
html, body { margin: 0 }
section { height: 60px }
a { display: block; width: 40px; height: 20px }
@media print {
    @page { size: A4; margin: 20mm }
    @page unused { size: A5; margin: 0 }
    #first, #last { break-after: page }
    #third { page-break-before: always }
    #last { margin-top: 16px }
    .separator { page-break-after: always }
}
</style>
<section id="first"><a href="#last">First</a></section>
<section>Second</section>
<section id="third">Third</section>
<div class="separator"></div>
<section id="last">Fourth</section>"##;
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(html));
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-PAGED",
        "TID-PDF-PAGED",
        "SID-PDF-PAGED",
        &url,
    )
    .await;

    let a4 = (210.0 * 72.0 / 25.4, 297.0 * 72.0 / 25.4);
    let margin = 20.0 * 72.0 / 25.4;
    for (id, prefer, ranges, paper, first_page_margin, expected) in [
        (
            1310,
            true,
            "",
            a4,
            Some((margin, margin)),
            &["First", "Second", "Third", "Fourth"][..],
        ),
        (
            1311,
            false,
            "",
            (612.0, 792.0),
            None,
            &["First", "Second", "Third", "Fourth"][..],
        ),
        (1312, true, "2", a4, None, &["Second"][..]),
    ] {
        ctx.process_async(json!({
            "id": id, "method": "Page.printToPDF", "sessionId": "SID-PDF-PAGED",
            "params": {"preferCSSPageSize": prefer, "pageRanges": ranges}
        }))
        .await;
        let bytes = screenshot_bytes(&take_response_by_id(&mut ctx, id));
        let pdf = lopdf::Document::load_mem(&bytes).unwrap();
        let pages = pdf.get_pages();
        assert_eq!(pages.len(), expected.len());
        for (&number, &expected) in pages.keys().zip(expected) {
            assert_eq!(pdf.extract_text(&[number]).unwrap().trim(), expected);
        }
        let first = pdf.get_dictionary(pages[&1]).unwrap();
        let media_box = first.get(b"MediaBox").unwrap().as_array().unwrap();
        let near = |value: &lopdf::Object, expected: f32| {
            let actual = value.as_float().unwrap();
            assert!((actual - expected).abs() < 0.02, "{actual} != {expected}");
        };
        near(&media_box[2], paper.0);
        near(&media_box[3], paper.1);
        if let Some((left, top)) = first_page_margin {
            let annot = &first.get(b"Annots").unwrap().as_array().unwrap()[0];
            let annot = pdf.get_dictionary(annot.as_reference().unwrap()).unwrap();
            let rect = annot.get(b"Rect").unwrap().as_array().unwrap();
            near(&rect[0], left);
            near(&rect[3], paper.1 - top);
            let (_, destination) = pdf.dereference(annot.get(b"Dest").unwrap()).unwrap();
            let destination = destination.as_array().unwrap();
            assert_eq!(destination[0].as_reference().unwrap(), pages[&4]);
            near(&destination[3], paper.1 - top - 12.0);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_fits_to_requested_paper_in_css_page_orientation() {
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-ORIENTATION",
        "TID-PDF-ORIENTATION",
        "SID-PDF-ORIENTATION",
        "data:text/html,<!doctype html><style></style><p>Landscape report</p>",
    )
    .await;

    for (id, css_size) in [(1320, "landscape"), (1322, "A4 landscape")] {
        ctx.process_async(json!({
            "id": id, "method": "Runtime.evaluate", "sessionId": "SID-PDF-ORIENTATION",
            "params": {"expression": format!(
                "document.querySelector('style').textContent = '@page {{size: {css_size}; margin: 0}}'"
            )}
        })).await;
        let response = take_response_by_id(&mut ctx, id);
        assert!(response.get("error").is_none(), "{response}");
        assert!(
            response["result"]["exceptionDetails"].is_null(),
            "{response}"
        );
        ctx.process_async(json!({
            "id": id + 1, "method": "Page.printToPDF", "sessionId": "SID-PDF-ORIENTATION"
        }))
        .await;
        let bytes = screenshot_bytes(&take_response_by_id(&mut ctx, id + 1));
        let pdf = lopdf::Document::load_mem(&bytes).unwrap();
        let page = pdf.get_dictionary(pdf.get_pages()[&1]).unwrap();
        let bounds = page.get(b"MediaBox").unwrap().as_array().unwrap();
        assert_eq!(bounds[2].as_float().unwrap(), 792.0, "{css_size}");
        assert_eq!(bounds[3].as_float().unwrap(), 612.0, "{css_size}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_uses_requested_margins_for_media_queries_and_css_margins_for_layout() {
    let html = r#"<!doctype html><style>
@page { margin: 100px }
html, body { margin: 0 }
a { display: block; width: 50vw; height: 20px }
@media print and (width: 8.5in) and (height: 11in) {
    div { break-before: page }
}
</style>
First page
<div><a href="https://example.test/second">Second page</a></div>"#;
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(html));
    let mut ctx = TestContext::new();
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-MEDIA",
        "TID-PDF-MEDIA",
        "SID-PDF-MEDIA",
        &url,
    )
    .await;

    for (id, margin, page_count) in [(1330, 0.0, 2), (1331, 0.5, 1)] {
        ctx.process_async(json!({
            "id": id, "method": "Page.printToPDF", "sessionId": "SID-PDF-MEDIA",
            "params": {
                "marginTop": margin, "marginRight": margin,
                "marginBottom": margin, "marginLeft": margin
            }
        }))
        .await;
        let bytes = screenshot_bytes(&take_response_by_id(&mut ctx, id));
        let pdf = lopdf::Document::load_mem(&bytes).unwrap();
        let pages = pdf.get_pages();
        assert_eq!(pages.len(), page_count as usize, "margin {margin}");
        if page_count == 2 {
            assert_eq!(pdf.extract_text(&[1]).unwrap().trim(), "First page");
            assert_eq!(pdf.extract_text(&[2]).unwrap().trim(), "Second page");
        }
        let page = pdf.get_dictionary(pages[&page_count]).unwrap();
        let annot = &page.get(b"Annots").unwrap().as_array().unwrap()[0];
        let annot = pdf.get_dictionary(annot.as_reference().unwrap()).unwrap();
        let rect = annot.get(b"Rect").unwrap().as_array().unwrap();
        let left = rect[0].as_float().unwrap();
        let right = rect[2].as_float().unwrap();
        assert!((left - 75.0).abs() < 0.02, "CSS margin {left}");
        // 50vw uses the 616px CSS page area, so it occupies 231pt.
        assert!(
            (right - left - 231.0).abs() < 0.02,
            "link width {}",
            right - left
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn print_to_pdf_preserves_shaped_text_webfonts_and_selected_pages() {
    let latin = BASE64_STANDARD.encode(include_bytes!(
        "../../../../../moli-paint/tests/fixtures/moli-pdf.ttf"
    ));
    let cjk = BASE64_STANDARD.encode(include_bytes!(
        "../../../../../moli-layout/tests/fixtures/moli-cjk.ttf"
    ));
    let html = format!(
        r#"<!doctype html><meta charset="utf-8"><style>
@font-face{{font-family:Latin;font-weight:400 900;src:url(data:font/ttf;base64,{latin})}}
@font-face{{font-family:CJK;src:url(data:font/ttf;base64,{cjk})}}
html,body{{margin:0}} body{{font:650 20px Latin,CJK;white-space:nowrap}}
.first{{position:absolute;top:20px}} .second{{position:absolute;top:420px}}
</style><div class=first>Font <span style="color:red">Text</span> 123 中文 office fi</div><div class=second>Second page</div>"#
    );
    let url = format!("data:text/html;base64,{}", BASE64_STANDARD.encode(html));
    let mut ctx = TestContext::new_with_target_discovery_and_optional_resource_fetch_mask(
        false,
        moli_core::OptionalResourceFetchMask::FONT,
    );
    install_active_screenshot_page(
        &mut ctx,
        "BID-PDF-TEXT",
        "TID-PDF-TEXT",
        "SID-PDF-TEXT",
        &url,
    )
    .await;
    ctx.process_async(json!({"id": 1300,"method":"Emulation.setDeviceMetricsOverride","sessionId":"SID-PDF-TEXT","params":{"width":800,"height":300,"deviceScaleFactor":2,"mobile":false}})).await;
    take_response_by_id(&mut ctx, 1300);
    for (id, ranges, expected) in [
        (1301, "", "Font Text 123 中文 office fi Second page"),
        (1302, "2", "Second page"),
    ] {
        ctx.process_async(json!({"id":id,"method":"Page.printToPDF","sessionId":"SID-PDF-TEXT","params":{"paperWidth":4.0,"paperHeight":4.0,"marginTop":0,"marginBottom":0,"marginLeft":0,"marginRight":0,"pageRanges":ranges}})).await;
        let pdf = screenshot_bytes(&take_response_by_id(&mut ctx, id));
        let document = lopdf::Document::load_mem(&pdf).unwrap();
        let pages: Vec<_> = document.get_pages().keys().copied().collect();
        let text = document
            .extract_text(&pages)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(text, expected);
        assert_eq!(pages.len(), if ranges.is_empty() { 2 } else { 1 });
        assert!(
            document
                .objects
                .values()
                .any(|object| object.as_dict().is_ok_and(|dict| {
                    dict.get(b"BaseFont")
                        .and_then(lopdf::Object::as_name)
                        .is_ok_and(|name| String::from_utf8_lossy(name).contains("MoliPDF"))
                })),
            "the configured web font must actually be loaded and embedded"
        );
    }
}
