use super::*;
use base64::Engine as _;

const HTML: &str = r#"<!doctype html><style>html,body{margin:0}html{scrollbar-color:red blue}
#viewport{width:100vw;height:2000px;background:lime}
.scroller{position:absolute;top:0;width:200px;height:100px;overflow:scroll}
.content{width:400px;height:300px}
#stable{left:220px;scrollbar-gutter:stable both-edges}</style>
<div id=viewport></div><div id=scroller class=scroller><div class=content></div></div>
<div id=stable class=scroller><div class=content></div></div>"#;

async fn set_hidden(ctx: &mut TestContext, session: &str, hidden: bool) {
    expect_session_command_result(
        ctx,
        88500,
        session,
        "Emulation.setScrollbarsHidden",
        json!({"hidden":hidden}),
    )
    .await;
}

fn assert_root_scrollbar_png(bytes: &[u8], hidden: bool) {
    let image = moli_image::decode_png(bytes).unwrap();
    let offset = ((30 * image.width + image.width - 4) * 4) as usize;
    let pixel = &image.rgba[offset..offset + 4];
    if hidden {
        assert_eq!(pixel, &[0, 255, 0, 255]);
    } else {
        assert!(
            pixel == [255, 0, 0, 255] || pixel == [0, 0, 255, 255],
            "missing viewport control at {pixel:?}"
        );
    }
}

async fn assert_root_scrollbar(ctx: &mut TestContext, hidden: bool) {
    ctx.process_async(json!({
        "id":88508,
        "sessionId":"SID-1",
        "method":"Page.captureScreenshot",
    }))
    .await;
    let response = ctx.take_response_by_id(88508);
    let png = base64::engine::general_purpose::STANDARD
        .decode(
            response["result"]["data"]
                .as_str()
                .expect("scrollbar screenshot"),
        )
        .unwrap();
    assert_root_scrollbar_png(&png, hidden);
}

async fn metrics(ctx: &mut TestContext) -> serde_json::Value {
    evaluate(
        ctx,
        "[innerWidth,document.documentElement.clientWidth,document.documentElement.scrollWidth,scroller.clientWidth,scroller.clientHeight,stable.clientWidth,stable.clientHeight]",
    )
    .await
}

async fn load_fixture(ctx: &mut TestContext) {
    load_session_page_for_pending_emulation_test(ctx).await;
    expect_session_command_result(
        ctx,
        88501,
        "SID-1",
        "Emulation.setDeviceMetricsOverride",
        json!({"width":1280,"height":720,"deviceScaleFactor":1,"mobile":false}),
    )
    .await;
    ctx.install_buffered_navigation_fixture_for_session_owner(
        url::Url::parse("https://scrollbars.example/page").unwrap(),
        HTML.to_owned(),
        Some("SID-1"),
    )
    .await;
    ctx.capture_fixture_layout(Some("SID-1")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_updates_paint_and_preserves_geometry_and_author_styles() {
    let mut ctx = TestContext::new();
    load_fixture(&mut ctx).await;
    assert_eq!(
        metrics(&mut ctx).await,
        json!([1280, 1280, 1280, 200, 100, 200, 100])
    );
    evaluate(
        &mut ctx,
        "scroller.scrollLeft=20;scroller.scrollTop=40;scrollTo(0,100);undefined",
    )
    .await;
    for hidden in [true, false, true] {
        set_hidden(&mut ctx, "SID-1", hidden).await;
        assert_eq!(
            metrics(&mut ctx).await,
            json!([1280, 1280, 1280, 200, 100, 200, 100]),
        );
        assert_eq!(
            evaluate(&mut ctx, "[scroller.scrollLeft,scroller.scrollTop,scrollY,getComputedStyle(scroller).overflow,getComputedStyle(scroller).scrollbarWidth,getComputedStyle(stable).scrollbarGutter]").await,
            json!([20,40,100,"scroll","auto","stable both-edges"]),
        );
        assert_root_scrollbar(&mut ctx, hidden).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_validates_params_and_requires_layout_without_changing_policy() {
    let mut ctx = TestContext::new();
    load_fixture(&mut ctx).await;
    for params in [
        json!({}),
        json!({"hidden":null}),
        json!({"hidden":0}),
        json!({"hidden":"true"}),
    ] {
        ctx.process_async(json!({"id":88502,"sessionId":"SID-1","method":"Emulation.setScrollbarsHidden","params":params})).await;
        ctx.expect_error(88502, -32602, "InvalidParams");
    }
    assert_eq!(
        metrics(&mut ctx).await,
        json!([1280, 1280, 1280, 200, 100, 200, 100])
    );

    let mut mock = TestContext::new_with_layout_policy(moli_core::LayoutPolicy::Mock);
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.attach_active_session("SID-1");
    mock.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    expect_session_command_error(
        &mut mock,
        88503,
        "SID-1",
        "Emulation.setScrollbarsHidden",
        json!({"hidden":true}),
        "Emulation.setScrollbarsHidden requires layout. Start Moli with --lazy or --realtime.",
    )
    .await;
    mock.with_fixture(|conn| {
        assert!(!{
            conn.emulation_session_state_for_session_owner(Some("SID-1"))
                .unwrap()
                .scrollbars_hidden
        })
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_is_replayed_before_navigation_scripts_and_initial_page_creation() {
    let mut ctx = TestContext::new();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.begin_active_target_initial_empty_document("about:blank".to_owned());
    bc.attach_active_session("SID-1");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    expect_session_command_result(
        &mut ctx,
        88502,
        "SID-1",
        "Emulation.setEmulatedMedia",
        json!({"features":[{"name":"prefers-color-scheme","value":"dark"}]}),
    )
    .await;
    expect_session_command_result(
        &mut ctx,
        88503,
        "SID-1",
        "Emulation.setDeviceMetricsOverride",
        json!({"width":900,"height":500,"deviceScaleFactor":1,"mobile":false}),
    )
    .await;
    set_hidden(&mut ctx, "SID-1", true).await;
    // Materialize the staged about:blank Page first, then navigate to a new
    // Document. Both direct HTML creation and prepared commit must inherit.
    let owner = crate::conn::CommandOwnerScope::for_session("SID-1");
    let pending = ctx.with_fixture(|conn| {
        conn.start_initial_document_page_ensure_for_owner(&owner)
            .expect("initial Page ensure")
            .expect("staged initial Page")
    });
    let completed = pending.wait().await.expect("initial Page creation");
    (completed)
        .install_using(&mut crate::conn::ProtocolWorkflowDriver::new(ctx.handle()))
        .await
        .map(|_| ())
        .expect("initial Page installation");
    assert_eq!(
        evaluate(
            &mut ctx,
            "document.documentElement.clientWidth === innerWidth"
        )
        .await,
        json!(true)
    );
    for hidden in [true, false, true] {
        set_hidden(&mut ctx, "SID-1", hidden).await;
        let html = format!(
            "{HTML}<script>globalThis.__initial = [innerWidth,document.documentElement.clientWidth,scroller.clientWidth,matchMedia('(prefers-color-scheme: dark)').matches];</script>"
        );
        ctx.install_buffered_navigation_fixture_for_session_owner(
            url::Url::parse("https://scrollbars.example/next").unwrap(),
            html,
            Some("SID-1"),
        )
        .await;
        assert_eq!(
            evaluate(&mut ctx, "__initial[1] === __initial[0]").await,
            json!(true)
        );
        assert_eq!(evaluate(&mut ctx, "__initial[2]").await, json!(200));
        assert_eq!(evaluate(&mut ctx, "__initial[0]").await, json!(900));
        assert_eq!(evaluate(&mut ctx, "__initial[3]").await, json!(true));
        assert_root_scrollbar(&mut ctx, hidden).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_is_applied_before_buffered_response_scripts() {
    assert_auxiliary_navigation_scrollbar_initialization(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_is_applied_before_network_response_scripts() {
    assert_auxiliary_navigation_scrollbar_initialization(true).await;
}

async fn assert_auxiliary_navigation_scrollbar_initialization(network_response: bool) {
    let mut conn = crate::testing::real_layout_test_connection();
    let mut browser_context = BrowserContext::new("BID-1".into());
    browser_context.set_active_target_id("TID-1");
    browser_context.attach_active_session("SID-1");
    conn.install_browser_context_fixture_for_test(browser_context);
    for hidden in [true, false, true] {
        // Startup hiding is disabled; only the target's emulation policy changes.
        assert!(
            conn.update_emulation_state_for_session_owner(Some("SID-1"), |state| {
                assert!(
                    state
                        .expect("target emulation state")
                        .set_scrollbars_hidden(hidden)
                );
            })
        );
        let url = url::Url::parse("https://scrollbars.example/auxiliary").unwrap();
        let html = format!(
            "{HTML}<script>globalThis.__initialClientWidth = scroller.clientWidth;</script>"
        );
        // Exercise the public helpers that build on the resident engine,
        // rather than the test fixture's prepared-navigation path.
        let mut navigation = if network_response {
            let response = moli_core::page::NavigationResponse::from_text_body(
                url.clone(),
                200,
                Vec::new(),
                html,
            );
            conn.build_navigation_from_network_response_async(
                url,
                "GET".into(),
                Vec::new().into(),
                moli_fetch::NetworkFetchResult::without_request_observation(response),
            )
            .await
            .expect("network response navigation")
        } else {
            conn.build_loaded_navigation_from_buffered_response_async(
                url,
                "GET".into(),
                Vec::new().into(),
                200,
                Vec::new(),
                html,
            )
            .await
            .expect("buffered response navigation")
        };
        let widths = navigation
            .page
            .evaluate_runtime_expression_by_value_async(
                "[__initialClientWidth, scroller.clientWidth]",
            )
            .await
            .expect("initial and current scrollbar geometry");
        assert_eq!(widths["value"], json!([200, 200]));
        let snapshot = navigation
            .page
            .start_capture_screenshot()
            .unwrap()
            .wait()
            .await
            .unwrap();
        let moli_core::page::RendererCaptureScreenshotReply::Captured(image) =
            navigation.page.finish_capture_screenshot(snapshot).unwrap()
        else {
            panic!("auxiliary viewport screenshot");
        };
        assert_root_scrollbar_png(&image.bytes, hidden);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_respects_session_noops_and_detach_cleanup() {
    let mut ctx = TestContext::new();
    load_fixture(&mut ctx).await;
    ctx.process_async(json!({"id":88504,"method":"Target.attachToTarget","params":{"targetId":"TID-1","flatten":true}})).await;
    let b = ctx.take_response_by_id(88504)["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    for (session, hidden, expected) in [
        ("SID-1", true, true),
        (b.as_str(), false, true),
        (b.as_str(), true, true),
        ("SID-1", false, false),
        (b.as_str(), true, false),
        (b.as_str(), false, false),
        ("SID-1", true, true),
    ] {
        set_hidden(&mut ctx, session, hidden).await;
        assert_root_scrollbar(&mut ctx, expected).await;
    }
    ctx.process_async(
        json!({"id":88505,"method":"Target.detachFromTarget","params":{"sessionId":b}}),
    )
    .await;
    ctx.expect_result(88505, json!({}), None);
    assert_root_scrollbar(&mut ctx, true).await;
    ctx.process_async(json!({"id":88506,"method":"Target.attachToTarget","params":{"targetId":"TID-1","flatten":true}})).await;
    let c = ctx.take_response_by_id(88506)["result"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    set_hidden(&mut ctx, &c, true).await;
    ctx.process_async(
        json!({"id":88507,"method":"Target.detachFromTarget","params":{"sessionId":c}}),
    )
    .await;
    ctx.expect_result(88507, json!({}), None);
    assert_root_scrollbar(&mut ctx, false).await;
    set_hidden(&mut ctx, "SID-1", true).await;
    // Repeating the remaining handler's raw true is a no-op.
    assert_root_scrollbar(&mut ctx, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn scrollbars_hidden_false_and_detach_preserve_the_browser_startup_flag() {
    let conn = crate::CdpConnection::new_with_initial_storage_partition_and_runtime_config(
        crate::CdpInitialStoragePartition::temporary().unwrap(),
        moli_core::runtime::NavigationRuntimeConfig::new(
            moli_fetch::FetchConfig::default(),
            moli_core::OptionalResourceFetchMask::NONE,
            true,
            moli_core::LayoutPolicy::Lazy,
        )
        .with_scrollbars_hidden(true),
    );
    let mut ctx = TestContext::from_conn(conn);
    load_fixture(&mut ctx).await;
    for hidden in [false, true, false, true] {
        set_hidden(&mut ctx, "SID-1", hidden).await;
        assert_root_scrollbar(&mut ctx, true).await;
        assert_eq!(
            metrics(&mut ctx).await,
            json!([1280, 1280, 1280, 200, 100, 200, 100])
        );
    }
    {
        let (owner, updates) = ctx.with_fixture(|conn| {
            (
                crate::conn::CommandOwnerScope::capture(conn, Some("SID-1")),
                super::super::prepare_page_session_disposal(conn, "SID-1"),
            )
        });
        let completed = updates.wait().await;
        ctx.with_fixture(|conn| {
            completed
                .finish(conn.loaded_page_mut_for_owner(&owner))
                .into_result()
        })
    }
    .unwrap();
    // Disposing this handler also clears its device metrics override. Capture
    // the resulting default viewport before checking scrollbar geometry.
    ctx.capture_fixture_layout(Some("SID-1")).await;
    assert_eq!(
        evaluate(&mut ctx,"[innerWidth===document.documentElement.clientWidth,scroller.clientWidth,scroller.clientHeight,stable.clientWidth,stable.clientHeight]").await,
        json!([true, 200, 100, 200, 100])
    );
}
