#![cfg(feature = "devtools")]

use super::realtime_opportunity::run_opportunity;
use super::*;
use crate::runtime::{
    RendererCaptureScreencastFrameReply as Reply, RendererCaptureScreenshotReply,
    RendererCaptureScreenshotRequest, RendererOutputStreamIdentity, RendererOwnerLocalHostId,
    RendererScreencastPaintSession, RendererTurnOutputJournal,
};
use moli_page_types::{DevToolsSessionKey, LayoutPolicy};

#[test]
fn paused_screencast_repaints_after_a_scanned_preload_decodes() {
    use crate::{
        native_bridge::ScannedImagePreloadAdmission,
        network::{RendererResourceTaskRunner, ResourceRequestClient},
        protocol_types::{NavigationResponse, ViewportSurface},
        types::{ImageRequestCorsMode, ImageRequestKey},
    };
    use std::{sync::Arc, time::Duration};

    run_page_vm_large_stack_async_test("paused-preload-screencast", || async move {
        let loader = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let url = Url::parse("https://example.test/").unwrap();
        let image_url = url.join("held.png").unwrap();
        let mut page = test_page_vm_with_loader_and_document_url(&loader, Vec::new(), url);
        page.layout_configuration.policy = LayoutPolicy::Lazy;
        page.vm_mut().set_layout_policy(LayoutPolicy::Lazy);
        page.set_viewport_surface(Some(ViewportSurface {
            inner_width: 32,
            inner_height: 32,
            outer_width: 32,
            outer_height: 32,
            screen_width: 32,
            screen_height: 32,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut()
            .eval(
                r#"document.body.style.margin = '0';
                document.body.innerHTML =
                    '<div style="width:20px;height:20px;background:lime url(/held.png)"></div>';"#,
            )
            .unwrap();
        page.vm_mut().publish_layout().unwrap();

        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let key = ImageRequestKey::with_density(
            image_url.as_str().to_owned(),
            ImageRequestCorsMode::NoCors,
            1.0,
        );
        let ScannedImagePreloadAdmission::Fetch(preload) =
            host.borrow_mut().admit_scanned_image_preload(key)
        else {
            panic!("the current document should admit the scanned image");
        };

        let target = page.vm().devtools_target();
        let pause = target.pause_ref();
        let agent = page.devtools_agent_token();
        pause.configure_page_route(RendererTurnOutputJournal::new(
            RendererOutputStreamIdentity::new_page(
                RendererOwnerLocalHostId::new_for_testing(1),
                PageId::new_for_testing(1),
                agent,
            ),
        ));
        // Keep the renderer in the pause-loop state while the worker decodes.
        target
            .outbound_route(agent, DevToolsSessionKey::Primary)
            .route_notification(
                &serde_json::json!({"method":"Debugger.paused","params":{"callFrames":[]}}).into(),
            );
        assert!(pause.enter_pause().is_some());
        let Reply::Captured(pending) = page
            .capture_screencast_frame(viewport_screencast_request(None))
            .unwrap()
        else {
            panic!("expected a paused frame with the pending preload");
        };
        let pixels = moli_image::decode_png(&pending.image.bytes).unwrap();
        assert_eq!(&pixels.rgba[..4], &[0, 255, 0, 255]);
        assert!(
            page.vm()
                .css_image_resource_observability_for_test()
                .4
                .is_empty()
        );
        let next = viewport_screencast_request(Some(pending.visual_state));
        assert!(matches!(
            page.capture_screencast_frame(next.clone()).unwrap(),
            Reply::Unchanged
        ));

        let pixels = moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap();
        let encoded = moli_parkable_image::ParkableImageManager::default()
            .from_frozen_bytes(moli_image::encode_png(&pixels).unwrap().bytes);
        let response = NavigationResponse::from_text_body(
            image_url.clone(),
            200,
            vec![("Content-Type".into(), b"image/png".to_vec())],
            String::new(),
        );
        preload.finish_network_result(
            RendererResourceTaskRunner::for_test(),
            Arc::new(Ok(response)),
            Some(crate::resource::EncodedImage::uncached(encoded)),
            true,
        );
        tokio::time::timeout(Duration::from_secs(3), preload.wait_outcome())
            .await
            .expect("the preload worker should finish decoding");
        assert!(
            page.vm()
                .css_image_resource_is_ready_for_test(image_url.as_str())
        );
        assert!(page.vm().is_debugger_paused());
        let next = page.capture_screencast_frame(next);
        pause.leave_pause();
        let Reply::Captured(ready) = next.unwrap() else {
            panic!("a paint-ready scanned preload should invalidate the previous frame");
        };
        let pixels = moli_image::decode_png(&ready.image.bytes).unwrap();
        assert_eq!(&pixels.rgba[..4], &[255, 0, 0, 255]);
    });
}

async fn wait_for_css_image(
    page: &mut PageVm,
    loader: &crate::network::ResourceRequestClient,
    wake: &mut tokio::sync::mpsc::UnboundedReceiver<crate::page_task_queue::RendererOwnerWake>,
    image_url: &str,
) {
    let completion = page.vm().css_image_completion_notify_for_test();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let notified = completion.notified();
            if page.vm().css_image_resource_is_ready_for_test(image_url) {
                break;
            }
            if !page
                .run_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::ResourceCompletion,
                    loader,
                )
                .await
                .unwrap()
            {
                tokio::select! {
                    _ = notified => {},
                    message = wake.recv() => assert!(message.is_some()),
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("CSS image must decode: {image_url}"));
}

#[test]
fn lazy_captures_release_svg_scenes_and_rasters_between_frames() {
    use crate::runtime::RendererDevToolsPageReply;

    run_page_vm_large_stack_async_test("lazy-svg-capture", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let (mut page, _, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.test/lazy-svg-capture").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Lazy;
        page.vm_mut().set_layout_policy(LayoutPolicy::Lazy);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 40,
            inner_height: 40,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="2" height="4" fill="red"/></svg>"#;
        let url = format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(svg)
        );
        page.vm_mut()
            .eval(&format!(
                "document.body.style.cssText = 'margin:0;background:white url({url}) repeat'"
            ))
            .unwrap();
        let viewport = moli_layout::PaintViewport::new(40, 40, 1.0);
        page.vm_mut()
            .screenshot_layout_snapshot(viewport)
            .unwrap()
            .expect("initial layout");
        wait_for_css_image(&mut page, &loader, &mut wake, &url).await;

        let session = RendererScreencastPaintSession::default();
        for _ in 0..3 {
            // The decoded resource shares this scene by viewport while the
            // snapshot is alive. Each cached raster holds a weak key to it.
            let snapshot = page
                .vm_mut()
                .screenshot_layout_snapshot(viewport)
                .unwrap()
                .unwrap();
            let svg = &snapshot.svg_images[0].image;
            let scene = Arc::downgrade(svg);
            let baseline = Arc::weak_count(svg);

            // A live cache holds one raster for the entire 10 by 10 grid.
            let mut cache = moli_paint::RasterCache::default();
            let expected = cache.raster_snapshot(&snapshot).unwrap();
            assert_eq!(Arc::weak_count(svg), baseline + 1);
            drop(cache);
            assert_eq!(Arc::weak_count(svg), baseline);

            let check_released = |page: &PageVm| {
                assert_eq!(
                    scene.strong_count(),
                    1,
                    "only the reference snapshot owns the scene"
                );
                assert_eq!(
                    Arc::weak_count(svg),
                    baseline,
                    "a raster key survived capture"
                );
                assert!(!page.vm().has_screencast_paint_for_test());
                assert!(!session.has_raster_stream_for_test());
            };
            let RendererCaptureScreenshotReply::Captured(image) = page
                .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
                .unwrap()
            else {
                panic!("expected a screenshot");
            };
            check_released(&page);

            // The convenience capture helper also finishes worker jobs inline.
            // Inspect the dispatch result before any such job can be consumed.
            let RendererDevToolsPageReply::CaptureScreencastFrame(Reply::Captured(frame)) = page
                .dispatch_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                    paint_session: Some(session.clone()),
                    ..viewport_screencast_request(None)
                })
                .unwrap()
            else {
                panic!("Lazy screencasts must finish on the page owner");
            };
            check_released(&page);
            drop(snapshot);
            assert!(scene.upgrade().is_none());

            assert_eq!(&expected.rgba[36 * 4..37 * 4], &[255, 0, 0, 255]);
            assert_eq!(
                moli_image::decode_png(&image.bytes).unwrap().rgba,
                expected.rgba
            );
            assert_eq!(
                moli_image::decode_png(&frame.image.bytes).unwrap().rgba,
                expected.rgba
            );
        }
    });
}

#[test]
fn realtime_css_images_load_during_rendering_and_repaint_with_retained_layout() {
    use crate::runtime::tests::spawn_owner_wake_gated_binary_server_with_content_type;
    use std::time::Duration;

    run_page_vm_large_stack_async_test("realtime-css-images", || async move {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="3"><rect width="3" height="3" fill="red"/></svg>"#;
        let (base, request_seen, release_image, server) =
            spawn_owner_wake_gated_binary_server_with_content_type(
                "/css.svg",
                svg.to_vec(),
                "image/svg+xml",
            )
            .await;
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::IMAGE,
        );
        let (mut page, _, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse(&format!("{base}/document")).unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut().eval(r#"
            document.head.innerHTML = `<style>
                html,body { margin: 0; background: white }
                div { position: absolute; top: 0; width: 12px; height: 12px }
                #border { left: 0; border: 4px solid lime; border-image: url(/css.svg) 1 / 4px }
                #background { left: 24px; background-image: url(/unused.svg) }
                #background { background: url(/css.svg) center / cover }
                #mask { left: 48px; background: blue; mask: url(/css.svg) center / cover }
            </style>`;
            document.body.innerHTML = '<div id=border></div><div id=background></div><div id=mask></div>';
            requestAnimationFrame(() => {});
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), request_seen)
            .await
            .unwrap()
            .unwrap();
        let image_url = format!("{base}/css.svg");
        assert_eq!(
            page.vm()
                .css_image_resource_observability_for_test()
                .4
                .as_slice(),
            std::slice::from_ref(&image_url)
        );

        let session = RendererScreencastPaintSession::default();
        let request = |state| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(state)
        };
        let Reply::Captured(pending) = page.capture_screencast_frame(request(None)).unwrap() else {
            panic!("expected a frame with a pending CSS image");
        };
        let pixels = moli_image::decode_png(&pending.image.bytes).unwrap();
        assert_eq!(&pixels.rgba[4..8], &[255; 4]);
        assert_eq!(&pixels.rgba[100..104], &[255; 4]);
        let passes = page.vm().layout_pass_observability_for_test().1;

        release_image.send(()).unwrap();
        server.await.unwrap();
        wait_for_css_image(&mut page, &loader, &mut wake, &image_url).await;

        let timing = page.vm_mut().eval(&format!(
            "JSON.stringify(performance.getEntriesByName({image_url:?}).map(entry => [entry.initiatorType, entry.responseStatus, entry.encodedBodySize, entry.decodedBodySize]))"
        )).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&timing).unwrap(),
            serde_json::json!([["css", 200, svg.len(), svg.len()]])
        );

        let Reply::Captured(ready) = page
            .capture_screencast_frame(request(Some(pending.visual_state)))
            .unwrap()
        else {
            panic!("decoding the CSS image must produce a new frame");
        };
        let pixels = moli_image::decode_png(&ready.image.bytes).unwrap();
        assert_eq!(&pixels.rgba[4..8], &[255, 0, 0, 255]);
        assert_eq!(&pixels.rgba[100..104], &[255, 0, 0, 255]);
        assert_eq!(&pixels.rgba[196..200], &[0, 0, 255, 255]);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
    });
}

#[test]
fn realtime_capture_keeps_clean_tokens_across_frames_and_paints_current_style() {
    run_page_vm_large_stack_async_test("realtime-capture", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-capture").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 40,
            inner_height: 30,
            outer_width: 40,
            outer_height: 30,
            screen_width: 40,
            screen_height: 30,
            screen_avail_width: 40,
            screen_avail_height: 30,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        // The live viewport setter also queues its existing environment event.
        // Complete that initialization task before driving explicit frames.
        page.run_exact_selected_page_task_for_test(
            PageSelectedTaskTestSelector::RenderingUpdate,
            &loader,
        )
        .await
        .unwrap();
        page.vm_mut().eval(r#"
            document.documentElement.style.margin='0';document.body.style.margin='0';
            document.body.innerHTML='<div id=target style="width:10px;height:10px;background:red"><span></span></div>';
            const canvas = document.createElement('canvas');
            canvas.width = 8;canvas.height = 8;
            canvas.style.cssText = 'position:absolute;top:0;left:32px';
            document.body.append(canvas);
            window.paintCanvas = color => {
                const context = canvas.getContext('2d');
                context.fillStyle = color;
                context.fillRect(0, 0, 8, 8);
            };
            paintCanvas('green');
            window.ticks=0;window.report=0;
            window.ro=new ResizeObserver(entries=>report=entries[0].contentRect.width);ro.observe(target);
            requestAnimationFrame(()=>target.style.width='20px');
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(report)").unwrap(), "20");
        assert_eq!(
            page.vm()
                .layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );
        let session = RendererScreencastPaintSession::default();
        let request = |known_visual_state| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(known_visual_state)
        };
        let Reply::Captured(first) = page.capture_screencast_frame(request(None)).unwrap() else {
            panic!("initial capture");
        };
        let after_capture = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("getComputedStyle(target).width")
                .unwrap(),
            "20px"
        );
        page.vm_mut()
            .eval("requestAnimationFrame(()=>ticks++)")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(ticks)").unwrap(), "1");
        assert_eq!(
            page.capture_screencast_frame(request(Some(first.visual_state.clone())))
                .unwrap(),
            Reply::Unchanged
        );
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            after_capture,
            "clean CSSOM, rAF, RO and Unchanged must reuse the canonical tree"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );

        page.vm_mut()
            .eval("target.style.width='30px';target.style.background='blue'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(report)").unwrap(), "30");
        assert_eq!(
            page.vm()
                .layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );
        let after_rendering = page.vm().layout_pass_observability_for_test().1;
        let Reply::Captured(second) = page
            .capture_screencast_frame(request(Some(first.visual_state)))
            .unwrap()
        else {
            panic!("source change needs fresh pixels");
        };
        let image = moli_image::decode_png(&second.image.bytes).unwrap();
        assert_eq!(&image.rgba[..4], &[0, 0, 255, 255]);
        assert_eq!(&image.rgba[128..132], &[0, 128, 0, 255]);
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            after_rendering
        );
        assert_eq!(
            page.capture_screencast_frame(request(Some(second.visual_state.clone())))
                .unwrap(),
            Reply::Unchanged
        );
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            after_rendering
        );
        page.vm_mut().eval("paintCanvas('red')").unwrap();
        let Reply::Captured(canvas_frame) = page
            .capture_screencast_frame(request(Some(second.visual_state)))
            .unwrap()
        else {
            panic!("canvas resource change needs fresh pixels");
        };
        let image = moli_image::decode_png(&canvas_frame.image.bytes).unwrap();
        assert_eq!(&image.rgba[128..132], &[255, 0, 0, 255]);

        let passes = page.vm().layout_pass_observability_for_test().1;
        let mut visual_state = canvas_frame.visual_state;
        for (opacity, visible) in [(0, false), (1, true)] {
            page.vm_mut()
                .eval(&format!("target.style.opacity='{opacity}'"))
                .unwrap();
            let Reply::Captured(frame) = page
                .capture_screencast_frame(request(Some(visual_state)))
                .unwrap()
            else {
                panic!("opacity change must produce current pixels");
            };
            let image = moli_image::decode_png(&frame.image.bytes).unwrap();
            assert_eq!(image.rgba.starts_with(&[0, 0, 255, 255]), visible);
            assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
            visual_state = frame.visual_state;
        }
    });
}

#[test]
fn realtime_screencast_refreshes_document_selection_and_live_range_paint() {
    run_page_vm_large_stack_async_test("realtime-screencast-selection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screencast-selection").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 240,
            inner_height: 120,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut()
            .eval(
                r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<div id="target">Select this text</div><iframe id="child" style="width:190px;height:48px;border:0"></iframe>';
            child.contentDocument.body.style.cssText = 'margin:0;background:white';
            child.contentDocument.body.innerHTML = '<div id="target">Child text selection</div>';
            window.selectText = doc => {
                const text = doc.getElementById('target').firstChild;
                window.liveRange = doc.createRange();
                liveRange.selectNodeContents(text);
                doc.getSelection().addRange(liveRange);
            };
            "#,
            )
            .unwrap();

        let session = RendererScreencastPaintSession::default();
        let request = |known| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(known)
        };
        let capture = |page: &mut PageVm, known| {
            let Reply::Captured(frame) = page.capture_screencast_frame(request(known)).unwrap()
            else {
                panic!("selection-only changes must produce a frame");
            };
            (
                moli_image::decode_png(&frame.image.bytes).unwrap().rgba,
                frame.visual_state,
            )
        };
        let fresh_pixels = |page: &mut PageVm| {
            let viewport = moli_layout::LayoutViewport::new(240, 120, 1.0);
            let snapshot = page
                .vm_mut()
                .screenshot_layout_snapshot(viewport)
                .unwrap()
                .expect("fresh screenshot");
            moli_paint::raster_snapshot(&snapshot).unwrap().rgba
        };
        let (unselected, mut known) = capture(&mut page, None);
        for document in ["document", "child.contentDocument"] {
            page.vm_mut()
                .eval(&format!("selectText({document})"))
                .unwrap();
            let (selected, state) = capture(&mut page, Some(known));
            assert_ne!(selected, unselected, "{document}");
            assert_eq!(selected, fresh_pixels(&mut page), "{document}");

            let shorten = "liveRange.setEnd(liveRange.endContainer, 4)";
            page.vm_mut().eval(shorten).unwrap();
            let (shortened, state) = capture(&mut page, Some(state));
            assert_ne!(shortened, selected, "{document}");
            assert_ne!(shortened, unselected, "{document}");
            page.vm_mut().eval(shorten).unwrap();
            assert_eq!(
                page.capture_screencast_frame(request(Some(state.clone())))
                    .unwrap(),
                Reply::Unchanged,
                "{document}"
            );
            assert_eq!(shortened, fresh_pixels(&mut page), "{document}");

            page.vm_mut()
                .eval(&format!("{document}.getSelection().removeAllRanges()"))
                .unwrap();
            let (cleared, state) = capture(&mut page, Some(state));
            assert_eq!(cleared, unselected, "{document}");
            known = state;
        }
    });
}

#[test]
fn realtime_screencast_reuses_numeric_layout_with_an_active_session() {
    run_page_vm_large_stack_async_test("realtime-screencast-layout-cache", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screencast-layout-cache").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval(
                r#"
            document.head.innerHTML = `<style>
                body{margin:0;display:flex;height:200px;align-items:flex-start}
                section{width:140px;flex:none}
                section div{height:12px;background:blue}
                #stable div{background:red}
            </style>`;
            document.body.innerHTML = '<section id=edited><div></div><div></div></section>' +
                '<section id=stable><div></div></section>';
        "#,
            )
            .unwrap();
        let session = RendererScreencastPaintSession::default();
        let request = |known| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(known)
        };
        let Reply::Captured(first) = page.capture_screencast_frame(request(None)).unwrap() else {
            panic!("initial screencast frame");
        };
        let before = moli_image::decode_png(&first.image.bytes).unwrap();
        assert_eq!(&before.rgba[500..504], &[0, 0, 255, 255]);

        page.vm_mut().eval("edited.style.width='120px'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let (_, builds, _, metrics) = page.vm().layout_pass_observability_for_test();
        let metrics = metrics.unwrap();
        assert!(metrics.retained_box_count > 0);
        assert!(metrics.retained_numeric_layout_hits > 0);
        assert!(page.vm().has_screencast_paint_for_test());

        let Reply::Captured(second) = page
            .capture_screencast_frame(request(Some(first.visual_state)))
            .unwrap()
        else {
            panic!("edited geometry must produce a new frame");
        };
        let after = moli_image::decode_png(&second.image.bytes).unwrap();
        assert_eq!(&after.rgba[500..504], &[255, 0, 0, 255]);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
    });
}

#[test]
fn realtime_projection_preserves_used_grid_tracks() {
    run_page_vm_large_stack_async_test("realtime-grid-projection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-grid-projection").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut()
            .eval(r#"
                document.body.style.cssText = 'margin:0;background:white';
                document.body.innerHTML = `
                    <div id="moving" style="width:60px;height:40px;transform:translateX(0px);background:red"></div>
                    <div id="trackGrid" style="width:80px;display:grid;grid-template-columns:20px 1fr"><div>G</div></div>
                `;
            "#)
            .unwrap();
        let session = RendererScreencastPaintSession::default();
        let request = |known| crate::runtime::RendererCaptureScreencastFrameRequest {
            paint_session: Some(session.clone()),
            ..viewport_screencast_request(known)
        };
        let Reply::Captured(first) = page.capture_screencast_frame(request(None)).unwrap() else {
            panic!("initial screencast frame");
        };
        let before = moli_image::decode_png(&first.image.bytes).unwrap();
        assert_eq!(&before.rgba[..4], &[255, 0, 0, 255]);

        let grid_columns = "getComputedStyle(trackGrid).gridTemplateColumns";
        assert_eq!(page.vm_mut().eval(grid_columns).unwrap(), "20px 60px");
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut().eval("moving.style.transform='translateX(14px)'; String(moving.getBoundingClientRect().x)").unwrap(),
            "14"
        );
        assert_eq!(page.vm_mut().eval(grid_columns).unwrap(), "20px 60px");
        let Reply::Captured(second) = page
            .capture_screencast_frame(request(Some(first.visual_state)))
            .unwrap()
        else {
            panic!("transform change must produce current pixels");
        };
        let after = moli_image::decode_png(&second.image.bytes).unwrap();
        assert_eq!(&after.rgba[..4], &[255, 255, 255, 255]);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);

        assert_eq!(
            page.vm_mut()
                .eval(&format!(
                    "trackGrid.style.gridTemplateColumns='30px 1fr'; {grid_columns}"
                ))
                .unwrap(),
            "30px 50px"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
    });
}

#[test]
fn realtime_screencast_releases_paint_when_the_document_becomes_empty() {
    run_page_vm_large_stack_async_test("realtime-screencast-empty", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screencast-empty").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        // Vertical writing mode keeps screen paint without a reusable layout.
        page.vm_mut()
            .eval("document.documentElement.style.writingMode = 'vertical-rl'; document.body.textContent = 'Visible text'")
            .unwrap();

        let session = RendererScreencastPaintSession::default();
        let _ = page
            .capture_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                paint_session: Some(session.clone()),
                ..viewport_screencast_request(None)
            })
            .unwrap();
        assert!(page.vm().has_screencast_paint_for_test());
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(
            !host.borrow().has_retained_layout_for_test(),
            "screen paint can outlive a pass that cannot retain layout",
        );

        page.vm_mut()
            .eval("window.savedRoot = document.documentElement; savedRoot.remove()")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(!page.vm().has_screencast_paint_for_test());

        page.vm_mut().eval("document.append(savedRoot)").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(page.vm().has_screencast_paint_for_test());
    });
}

#[test]
fn realtime_screenshot_uses_published_geometry_without_a_screencast() {
    use crate::native_bridge::LayoutPublicationRequest;
    use moli_layout::{LayoutFlushReason, LayoutViewport, PaintCaptureRequest};

    run_page_vm_large_stack_async_test("realtime-screenshot-published-geometry", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screenshot-published-geometry").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_scrollbars_hidden(true).unwrap();
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 120,
            inner_height: 80,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;height:200px;background:white';
            document.body.innerHTML =
                '<div style="width:95px;height:22px;background:navy"></div>' +
                '<div style="width:70px;height:40px;background:yellow;transform:translateX(10px)"></div>' +
                '<div id="tableSlot"></div>';
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(!page.vm().has_screencast_paint_for_test());

        let check_capture = |page: &mut PageVm, occasion, expected_passes| {
            let before = page.vm().layout_pass_observability_for_test().1;
            let RendererCaptureScreenshotReply::Captured(image) = page
                .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
                .unwrap()
            else {
                panic!("expected a screenshot");
            };
            assert_eq!(
                page.vm().layout_pass_observability_for_test().1,
                before + expected_passes,
                "{occasion}",
            );
            let actual = moli_image::decode_png(&image.bytes).unwrap();
            let fresh = page
                .vm_mut()
                .paint_layout_snapshot_with_capture(
                    LayoutViewport::new(120, 80, 1.0),
                    LayoutFlushReason::Screenshot,
                    PaintCaptureRequest::viewport(),
                    LayoutPublicationRequest::Transient,
                    None,
                )
                .unwrap()
                .unwrap();
            let expected = moli_paint::raster_snapshot(&fresh).unwrap();
            assert_eq!(actual.rgba, expected.rgba, "{occasion}");
            assert!(!page.vm().has_screencast_paint_for_test());
            actual.rgba
        };
        let initial = check_capture(&mut page, "initial publication", 0);
        page.vm_mut().eval("scrollTo(0, 12)").unwrap();
        let scrolled = check_capture(&mut page, "after scrolling", 0);
        assert_ne!(initial, scrolled);

        page.vm_mut()
            .eval(
                r#"
            document.getElementById('tableSlot').innerHTML =
                '<span style="font:12px monospace">Inline</span>' +
                '<span style="display:inline-block;width:12px;height:12px;background:lime"></span>';
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let mixed = check_capture(&mut page, "with mixed inline text and atomic content", 0);
        assert_ne!(scrolled, mixed);

        page.vm_mut()
            .eval(
                r#"
            document.getElementById('tableSlot').innerHTML =
                '<img id="broken" src="data:image/png;base64,AAAA">';
        "#,
            )
            .unwrap();
        assert!(
            page.run_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::DomManipulation(
                    PageDomManipulationTestFamily::ImageLoadEvent,
                ),
                &loader,
            )
            .await
            .unwrap()
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("[broken.width,broken.height].join('|')")
                .unwrap(),
            "16|16"
        );
        let fallback = check_capture(&mut page, "with a broken image", 0);
        assert_ne!(scrolled, fallback);
        assert_eq!(
            fallback,
            check_capture(&mut page, "second broken-image capture", 0)
        );
        page.vm_mut().eval("broken.alt = 'abc'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_ne!(
            fallback,
            check_capture(&mut page, "with alternative text", 0)
        );

        // Collapsed borders are removed from the retained layout world.
        page.vm_mut().eval(r#"
            document.getElementById('tableSlot').innerHTML = '<table style="border-collapse:collapse">' +
                '<tr><td style="border:4px solid red">Cell</td></tr></table>';
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        check_capture(&mut page, "collapsed table", 1);
    });
}

#[test]
fn realtime_screenshot_rebuilds_only_the_dirty_child_document() {
    run_page_vm_large_stack_async_test("realtime-screenshot-local-child", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screenshot-child").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_scrollbars_hidden(true).unwrap();
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 48,
            inner_height: 40,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = '<iframe id=frame style="display:block;width:40px;height:40px;border:0"></iframe>';
        "#).unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut().eval(r#"
            const doc = frame.contentDocument;
            doc.body.style.margin = '0';
            doc.body.innerHTML = '<div id=target style="width:4px;height:20px;background:red"></div>';
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let child = {
            let host = host.borrow();
            let frame = host.dom_host().element_handle_by_id("frame").unwrap();
            host.child_browsing_context_document_handle(frame).unwrap()
        };
        page.vm_mut().eval("frame.contentDocument.getElementById('target').style.cssText='width:20px;height:20px;background:lime'").unwrap();
        let RendererCaptureScreenshotReply::Captured(image) = page
            .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
            .unwrap()
        else {
            panic!("expected a screenshot");
        };
        let pixels = moli_image::decode_png(&image.bytes).unwrap();
        let position = (4 * 48 + 12) * 4;
        assert_eq!(&pixels.rgba[position..position + 4], &[0, 255, 0, 255]);
        assert_eq!(
            host.borrow().last_realtime_layout_documents_for_test(),
            std::collections::HashSet::from([child])
        );
    });
}

#[test]
fn realtime_screenshot_loads_replaced_border_image_after_geometry_read() {
    use crate::runtime::tests::spawn_owner_wake_gated_binary_server_with_content_type;
    use std::time::Duration;

    run_page_vm_large_stack_async_test("realtime-screenshot-border-image", || async move {
        let png_bytes = |color: [u8; 4]| {
            let pixels = moli_image::RgbaImage::try_new(3, 3, color.repeat(9)).unwrap();
            moli_image::encode_png(&pixels).unwrap().bytes
        };
        let initial_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png_bytes([255, 0, 0, 255])),
        );
        let (base, replacement_requested, release_replacement, server) =
            spawn_owner_wake_gated_binary_server_with_content_type(
                "/replacement.png",
                png_bytes([0, 0, 255, 255]).to_vec(),
                "image/png",
            )
            .await;
        let replacement_url = format!("{base}/replacement.png");
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_optional_resource_fetch_mask(
            crate::protocol_types::OptionalResourceFetchMask::IMAGE,
        );
        let (mut page, _, mut wake) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse(&format!("{base}/document")).unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 24,
            inner_height: 24,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut()
            .eval(&format!(
                r#"document.body.style.cssText = 'margin:0;background:white';
                document.body.innerHTML = '<div id="box"></div>';
                document.getElementById('box').style.cssText =
                    'width:12px;height:12px;border:4px solid lime;border-image:url("{initial_url}") 1 / 4px';"#,
            ))
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        wait_for_css_image(&mut page, &loader, &mut wake, &initial_url).await;

        let capture_border_pixel = |page: &mut PageVm| -> [u8; 4] {
            let RendererCaptureScreenshotReply::Captured(image) = page
                .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
                .unwrap()
            else {
                panic!("expected a screenshot");
            };
            let pixels = moli_image::decode_png(&image.bytes).unwrap();
            pixels.rgba[4..8].try_into().unwrap()
        };
        assert_eq!(capture_border_pixel(&mut page), [255, 0, 0, 255]);
        assert_eq!(
            page.vm_mut()
                .eval(
                    r#"const box = document.getElementById('box');
                    box.style.borderImageSource = 'url("/replacement.png")';
                    String(box.getBoundingClientRect().width)"#
                )
                .unwrap(),
            "20",
        );
        // The synchronous geometry read has consumed the style change.
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(host.borrow().realtime_screen_layout_is_current());
        assert!(!page.vm().has_screencast_paint_for_test());
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert!(
            !page
                .vm()
                .css_image_resource_observability_for_test()
                .4
                .contains(&replacement_url),
            "geometry reads must not admit CSS images",
        );

        capture_border_pixel(&mut page);
        assert!(
            page.vm()
                .css_image_resource_observability_for_test()
                .4
                .contains(&replacement_url),
            "the screenshot must admit the newly published border image",
        );
        tokio::time::timeout(Duration::from_secs(3), replacement_requested)
            .await
            .expect("the replacement image must be requested")
            .unwrap();
        release_replacement.send(()).unwrap();
        server.await.unwrap();
        wait_for_css_image(&mut page, &loader, &mut wake, &replacement_url).await;

        assert_eq!(capture_border_pixel(&mut page), [0, 0, 255, 255]);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
    });
}

#[test]
fn realtime_screenshot_reuses_active_screen_paint_and_svg_scenes() {
    use crate::runtime::{RendererScreenshotClip, RendererScreenshotRegion};

    run_page_vm_large_stack_async_test("realtime-screenshot-screen-paint", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screenshot-screen-paint").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_scrollbars_hidden(true).unwrap();
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 96,
            inner_height: 64,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;height:260px;background:white';
            document.body.innerHTML = `
                <svg style="display:block" width="20" height="20">
                    <rect id="shape" width="20" height="20" fill="red"/>
                </svg>
                <iframe id="distant" style="position:absolute;left:0;top:120px;width:32px;height:32px;border:0"></iframe>
                <div style="position:fixed;top:5px;left:60px;width:10px;height:10px;background:yellow"></div>
            `;
            const child = document.getElementById('distant').contentDocument;
            child.body.style.margin = '0';
            child.body.innerHTML =
                '<svg style="display:block" width="20" height="20"><rect width="20" height="20" fill="blue"/></svg>';
        "#).unwrap();

        let session = RendererScreencastPaintSession::default();
        let screencast = |page: &mut PageVm| {
            let Reply::Captured(frame) = page
                .capture_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                    paint_session: Some(session.clone()),
                    ..viewport_screencast_request(None)
                })
                .unwrap()
            else {
                panic!("expected a screencast frame");
            };
            moli_image::decode_png(&frame.image.bytes).unwrap()
        };
        let screenshot = |page: &mut PageVm, region| {
            let RendererCaptureScreenshotReply::Captured(image) = page
                .capture_screenshot(RendererCaptureScreenshotRequest {
                    region,
                    ..RendererCaptureScreenshotRequest::viewport_png()
                })
                .unwrap()
            else {
                panic!("expected an explicit screenshot");
            };
            moli_image::decode_png(&image.bytes).unwrap()
        };
        let before = crate::layout_renderer::svg_scene_count();
        let initial = screencast(&mut page);
        assert_eq!(&initial.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(crate::layout_renderer::svg_scene_count(), before + 1);
        let builds = page.vm().layout_pass_observability_for_test().1;

        let viewport = screenshot(&mut page, RendererScreenshotRegion::Viewport);
        assert_eq!(viewport.rgba, initial.rgba);
        assert_eq!(crate::layout_renderer::svg_scene_count(), before + 1);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);

        let clip = RendererScreenshotRegion::PageClip(RendererScreenshotClip {
            x: 0.0,
            y: 120.0,
            width: 20.0,
            height: 20.0,
            scale: 2.0,
        });
        let clipped = screenshot(&mut page, clip);
        assert_eq!((clipped.width, clipped.height), (40, 40));
        assert_eq!(&clipped.rgba[..4], [0, 0, 255, 255]);
        assert_eq!(crate::layout_renderer::svg_scene_count(), before + 2);
        assert_eq!(screencast(&mut page).rgba, initial.rgba);
        assert_eq!(crate::layout_renderer::svg_scene_count(), before + 2);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);

        page.vm_mut()
            .eval("document.getElementById('shape').setAttribute('fill','lime')")
            .unwrap();
        let updated = screenshot(&mut page, RendererScreenshotRegion::Viewport);
        assert_eq!(&updated.rgba[..4], [0, 255, 0, 255]);
        // Settle the pending style work from the mutation before measuring scroll.
        run_opportunity(&mut page, &loader).await.unwrap();
        let changed_builds = page.vm().layout_pass_observability_for_test().1;
        page.vm_mut().eval("scrollTo(0,100)").unwrap();
        let full = screenshot(&mut page, RendererScreenshotRegion::FullDocument);
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            changed_builds
        );

        drop(session);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while page.vm().has_screencast_paint_for_test() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the last consumer releases paint after explicit screenshots");

        let fresh = screenshot(&mut page, RendererScreenshotRegion::FullDocument);
        assert_eq!((full.width, full.height), (fresh.width, fresh.height));
        assert_eq!(full.rgba, fresh.rgba);
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            changed_builds + 1
        );
        assert!(!page.vm().has_screencast_paint_for_test());
    });
}

#[test]
fn realtime_screenshot_defers_lazy_image_admission_until_resumed() {
    run_page_vm_large_stack_async_test("realtime-screenshot-lazy-image", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        loader.set_image_fetch_enabled(true);
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screenshot-lazy-image").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 96,
            inner_height: 64,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;height:2200px';
            document.body.innerHTML = '<img id=probe loading=lazy ' +
                'style="position:absolute;top:2000px" width=20 height=20 ' +
                'src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7">';
        "#).unwrap();
        let image = page
            .vm()
            .document_runtime
            .get_element_by_id("probe")
            .unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let session = RendererScreencastPaintSession::default();
        assert!(matches!(
            page.capture_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                paint_session: Some(session.clone()),
                ..viewport_screencast_request(None)
            })
            .unwrap(),
            Reply::Captured(_)
        ));
        page.vm_mut().eval("probe.style.top = '0px'").unwrap();
        assert!(!host.borrow().has_pending_image_load_event_for_test(image));
        assert!(page.vm().has_screencast_paint_for_test());
        let builds = page.vm().layout_pass_observability_for_test().1;

        let target = page.vm().devtools_target();
        let pause = target.pause_ref();
        let agent = page.devtools_agent_token();
        pause.configure_page_route(RendererTurnOutputJournal::new(
            RendererOutputStreamIdentity::new_page(
                RendererOwnerLocalHostId::new_for_testing(1),
                PageId::new_for_testing(1),
                agent,
            ),
        ));
        target
            .outbound_route(agent, DevToolsSessionKey::Primary)
            .route_notification(
                &serde_json::json!({"method":"Debugger.paused","params":{"callFrames":[]}}).into(),
            );
        assert!(pause.enter_pause().is_some());
        let request = RendererCaptureScreenshotRequest::viewport_png();
        let paused = page.capture_screenshot(request.clone());
        pause.leave_pause();
        assert!(matches!(
            paused.unwrap(),
            RendererCaptureScreenshotReply::Captured(_)
        ));
        assert!(!host.borrow().has_pending_image_load_event_for_test(image));
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);

        assert!(matches!(
            page.capture_screenshot(request).unwrap(),
            RendererCaptureScreenshotReply::Captured(_)
        ));
        assert!(host.borrow().has_pending_image_load_event_for_test(image));
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);
    });
}

#[test]
fn realtime_screencast_reuses_published_scroll_and_matches_fresh_pixels() {
    run_page_vm_large_stack_async_test("realtime-screencast-scroll", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screencast-scroll").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 160,
            inner_height: 120,
            outer_width: 160,
            outer_height: 120,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.documentElement.style.margin = '0';
            document.body.style.cssText = 'margin:0;height:850px;background:white';
            document.body.innerHTML = `
                <div style="position:fixed;top:3px;right:3px;width:10px;height:10px;background:red"></div>
                <div id="overlay" style="position:fixed;top:37px;left:8px;width:35px;height:47px;background:magenta;clip:rect(1px,24px,40px,3px);z-index:1;opacity:.6"></div>
                <div id="scroller" style="position:absolute;top:58px;left:4px;width:70px;height:36px;overflow:auto;transform:translateX(.5px)">
                    <div style="position:sticky;top:0;height:8px;background:blue"></div>
                    <div style="height:130px;background:linear-gradient(yellow,green)"><span style="background:cyan">Text <span style="display:inline-block;width:8px;height:8px;background:black"></span> wraps</span></div>
                </div>
                <iframe id="frame" style="position:absolute;left:85px;top:50px;width:65px;height:45px;border:0"></iframe>
            `;
            const child = frame.contentDocument;
            child.documentElement.style.margin = '0';
            child.body.style.cssText = 'margin:0;height:350px;background:linear-gradient(orange,purple)';
            child.body.innerHTML = 'Child<iframe id="nested" style="position:absolute;left:5px;top:10px;width:24px;height:18px;border:0;transform:translateX(2px)"></iframe>';
            child.getElementById('nested').contentDocument.body.style.cssText = 'margin:0;background:lime';
        "#).unwrap();

        let session = RendererScreencastPaintSession::default();
        let capture = |page: &mut PageVm, session: &RendererScreencastPaintSession, known| {
            let Reply::Captured(frame) = page
                .capture_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                    paint_session: Some(session.clone()),
                    ..viewport_screencast_request(known)
                })
                .unwrap()
            else {
                panic!("changed scroll state must produce a frame");
            };
            (
                moli_image::decode_png(&frame.image.bytes).unwrap().rgba,
                frame.visual_state,
            )
        };
        let (initial_pixels, mut known) = capture(&mut page, &session, None);
        let nested_pixel = (64 * 160 + 95) * 4;
        assert_eq!(
            &initial_pixels[nested_pixel..nested_pixel + 4],
            &[0, 255, 0, 255]
        );
        let builds = page.vm().layout_pass_observability_for_test().1;
        let scroll_steps = [
            "scrollTo(0,18);scroller.scrollTop=9;frame.contentWindow.scrollTo(0,11)",
            "scrollTo(0,42);scroller.scrollTop=27;frame.contentWindow.scrollTo(0,25)",
            "scrollTo(0,0);scroller.scrollTop=0;frame.contentWindow.scrollTo(0,0)",
        ];
        let mut captured = Vec::new();
        for step in scroll_steps {
            page.vm_mut().eval(step).unwrap();
            let (pixels, state) = capture(&mut page, &session, Some(known));
            captured.push(pixels);
            known = state;
            assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        }
        assert_ne!(captured[0], initial_pixels);
        assert_ne!(captured[0], captured[1]);
        assert_eq!(captured[2], initial_pixels);

        let other_session = RendererScreencastPaintSession::default();
        capture(&mut page, &other_session, None);
        drop(session);
        capture(&mut page, &other_session, None);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        drop(other_session);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while page.vm().has_screencast_paint_for_test() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the last subscription releases paint while the page is idle");
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(host.borrow().has_retained_layout_for_test());

        let next_session = RendererScreencastPaintSession::default();
        capture(&mut page, &next_session, None);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);
        drop(next_session);

        for (step, pixels) in scroll_steps.into_iter().zip(captured) {
            page.vm_mut().eval(step).unwrap();
            let RendererCaptureScreenshotReply::Captured(fresh) = page
                .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
                .unwrap()
            else {
                panic!("fresh screenshot");
            };
            assert_eq!(moli_image::decode_png(&fresh.bytes).unwrap().rgba, pixels);
        }

        let session = RendererScreencastPaintSession::default();
        let (before_style, known) = capture(&mut page, &session, None);
        page.vm_mut()
            .eval("overlay.style.clip='rect(3px,31px,24px,13px)';overlay.style.zIndex='-1'")
            .unwrap();
        let (after_style, _) = capture(&mut page, &session, Some(known));
        assert_ne!(before_style, after_style);
        drop(session);
        let RendererCaptureScreenshotReply::Captured(fresh) = page
            .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
            .unwrap()
        else {
            panic!("fresh screenshot after the clip and stacking order changed");
        };
        assert_eq!(
            moli_image::decode_png(&fresh.bytes).unwrap().rgba,
            after_style
        );

        let session = RendererScreencastPaintSession::default();
        let (before_eviction, _) = capture(&mut page, &session, None);
        let nested_owner = {
            let host = host.borrow();
            let frame = host.dom_host().element_handle_by_id("frame").unwrap();
            let child = host.child_browsing_context_document_handle(frame).unwrap();
            let nested = host
                .dom_host()
                .element_handle_by_id_in_subtree(child, "nested")
                .unwrap();
            host.current_child_document_task_owner(nested).unwrap()
        };
        let builds = page.vm().layout_pass_observability_for_test().1;
        host.borrow()
            .retire_realtime_layout_working_set_for_test(nested_owner);
        let (after_eviction, _) = capture(&mut page, &session, None);
        assert_eq!(after_eviction, before_eviction);
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds + 1);
    });
}

#[test]
fn realtime_screencast_projects_visual_style_changes_without_layout() {
    run_page_vm_large_stack_async_test("realtime-screencast-visual-style", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
            &loader,
            Url::parse("https://example.com/realtime-screencast-visual-style").unwrap(),
        );
        page.layout_configuration.policy = LayoutPolicy::Realtime;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.set_scrollbars_hidden(true).unwrap();
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 96,
            inner_height: 72,
            outer_width: 96,
            outer_height: 72,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        page.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;height:300px;background:white';
            document.head.innerHTML = '<style>#other[style*="--make-wide"] {width:42px !important}</style>';
            document.body.innerHTML = `
                <div id="moving" style="position:absolute;left:8px;top:18px;width:24px;height:20px;background:red;transform:translateX(0px);opacity:.45">
                    <div id="child" style="position:fixed;left:4px;top:4px;width:5px;height:5px;background:blue"></div>
                </div>
                <div id="other" style="position:absolute;left:60px;top:18px;width:20px;height:20px;background:green;transform:translateY(0px)"></div>
                <div id="stack" style="position:absolute;left:10px;top:55px;opacity:.5">
                    <div id="raised" style="position:absolute;left:0;top:0;width:15px;height:15px;z-index:2;background:blue"></div>
                </div>
                <div id="cover" style="position:absolute;left:10px;top:55px;width:15px;height:15px;z-index:1;background:green"></div>
            `;
        "#).unwrap();
        let session = RendererScreencastPaintSession::default();
        let capture = |page: &mut PageVm| {
            let Reply::Captured(frame) = page
                .capture_screencast_frame(crate::runtime::RendererCaptureScreencastFrameRequest {
                    paint_session: Some(session.clone()),
                    ..viewport_screencast_request(None)
                })
                .unwrap()
            else {
                panic!("expected a screen frame");
            };
            moli_image::decode_png(&frame.image.bytes).unwrap().rgba
        };
        let before = capture(&mut page);
        let passes = page.vm().layout_pass_observability_for_test().1;
        let steps = [
            (
                "moving.style.transform='translateX(16px)'; moving.style.opacity='.75'; scrollTo(0,9);",
                "24,9,28,moving,cover",
            ),
            (
                "other.style.transform='translateY(6px)';",
                "24,9,28,moving,cover",
            ),
            ("other.style.transform='none';", "24,9,28,moving,cover"),
            ("other.style.scale='1.25';", "24,9,28,moving,cover"),
            ("other.style.scale='none';", "24,9,28,moving,cover"),
            ("moving.style.opacity='.25';", "24,9,28,moving,cover"),
            ("moving.style.opacity='.75';", "24,9,28,moving,cover"),
            ("stack.style.opacity='1';", "24,9,28,moving,raised"),
            ("stack.style.opacity='.5';", "24,9,28,moving,cover"),
        ];
        let geometry = r#"[moving.getBoundingClientRect().x, moving.getBoundingClientRect().y,
            child.getBoundingClientRect().x, document.elementFromPoint(25,12).id,
            document.elementFromPoint(14,48).id].join(',')"#;
        let mut previous = before;
        for (change, expected) in steps {
            let actual = page.vm_mut().eval(&format!("{change}{geometry}")).unwrap();
            assert_eq!(actual, expected);
            let pixels = capture(&mut page);
            assert_ne!(pixels, previous);
            assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
            previous = pixels;
        }
        let RendererCaptureScreenshotReply::Captured(fresh) = page
            .capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())
            .unwrap()
        else {
            panic!("fresh screenshot");
        };
        assert_eq!(moli_image::decode_png(&fresh.bytes).unwrap().rgba, previous);

        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("moving.style.width='42px'; String(moving.offsetWidth)")
                .unwrap(),
            "42"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("moving.style.transform='none'; [moving.getBoundingClientRect().x, child.getBoundingClientRect().x].join(',')")
                .unwrap(),
            "8,4"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let solves = host.borrow().realtime_main_numeric_solves_for_test();
        let passes = page.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page.vm_mut()
                .eval("other.style.setProperty('--make-wide','1'); other.style.transform='translateX(1px)'; String(other.offsetWidth)")
                .unwrap(),
            "42"
        );
        assert_eq!(
            host.borrow().realtime_main_numeric_solves_for_test(),
            solves + 1
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(
            page.vm_mut()
                .eval("const rect = other.getBoundingClientRect(); [rect.x, rect.width].join(',')")
                .unwrap(),
            "61,42"
        );
        assert_eq!(
            host.borrow().realtime_main_numeric_solves_for_test(),
            solves + 1
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, passes + 1);
    });
}
