use super::*;

#[tokio::test(flavor = "current_thread")]
async fn overlay_scrollbars_keep_inline_positioned_descendant_geometry() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/scrollbar-positioned.html")?,
        );
        let vm = page.vm_mut();
        vm.set_scrollbars_hidden(false);
        vm.eval(r#"
document.head.innerHTML = `<style>
html, body { margin: 0 }
.host { position: relative; width: 100px; height: 100px }
.absolute { position: absolute; left: 0; top: 0; width: 100px; height: 50px }
.marker { display: block; width: 20px; height: 20px; background: red }
.scroller { width: 100px; height: 100px; overflow: auto }
.scroller > div { width: 120px; height: 200px }
</style>`;
document.body.innerHTML = `<div class="host">X<span class="absolute"><span class="marker"></span></span></div>
<div class="scroller"><div></div></div>`;
"#)?;
        let snapshot = vm
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 350, 1.0))?
            .expect("scrollbar fixture layout");
        let metrics = vm.layout_pass_observability_for_test().3.expect("layout metrics");
        assert_eq!(metrics.numeric_layout_pass_count, 1);
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let offset = ((12 * image.width + 12) * 4) as usize;
        assert_eq!(&image.rgba[offset..offset + 4], &[255, 0, 0, 255]);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("overlay scrollbar fixture");
}

#[tokio::test(flavor = "current_thread")]
async fn overlay_scrollbars_paint_and_drag_outside_contents_clips() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let viewport = moli_layout::PaintViewport::new(160, 120, 1.0);
        for (case, rule, markup, thumb_x, outside, inside, scroll) in [
            (
                "rounded scroller",
                "#scroller{width:100px;height:100px;overflow:auto;border-radius:50px;scrollbar-color:red transparent}",
                "<div id=scroller><main></main></div>",
                96,
                (4, 4),
                (50, 50),
                "document.getElementById('scroller').scrollTop",
            ),
            (
                "clipped root",
                "html{position:absolute;top:0;left:0;width:100%;height:100%;overflow:auto;clip:rect(0,40px,120px,0);scrollbar-color:red transparent}",
                "<main></main>",
                156,
                (60, 50),
                (20, 50),
                "scrollY",
            ),
        ] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/overlay-scrollbar-clips.html")?,
            );
            page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: 160,
                inner_height: 120,
                device_pixel_ratio: 1.0,
                ..Default::default()
            }))?;
            let vm = page.vm_mut();
            vm.eval(&format!(
                r#"document.head.innerHTML = `<style>
                    html,body {{ margin: 0; padding: 0; background: white }}
                    main {{ width:100%; height:1000px; background:lime }}
                    {rule}
                    </style>`;
                    document.body.innerHTML = `{markup}`;"#,
            ))?;
            let snapshot = vm
                .screenshot_layout_snapshot(viewport)?
                .expect("overlay scrollbar fixture layout");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            let pixel = |(x, y): (u32, u32)| {
                let offset = ((y * image.width + x) * 4) as usize;
                <[u8; 4]>::try_from(&image.rgba[offset..offset + 4]).unwrap()
            };
            assert_eq!(pixel(outside), [255, 255, 255, 255], "{case} clips its contents");
            assert_eq!(pixel(inside), [0, 255, 0, 255], "{case} paints its contents");
            assert_eq!(pixel((thumb_x, 8)), [255, 0, 0, 255], "{case} paints its thumb");

            assert_eq!(vm.eval(scroll)?, "0", "{case} starts at the scroll origin");
            #[cfg(feature = "devtools")]
            {
                for (event, y, button, buttons) in [
                    ("mousedown", 8.0, 0, 1),
                    ("mousemove", 28.0, -1, 1),
                    ("mouseup", 28.0, 0, 0),
                ] {
                    vm.dispatch_mouse_event_at_point(
                        f64::from(thumb_x), y, event, button, Some(buttons), 0.0, 0.0,
                    )?;
                }
                let offset = vm.eval(scroll)?.parse::<f64>()?;
                assert!(offset > 100.0, "{case} thumb drag scrolled only {offset}px");
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("overlay scrollbar clipping fixture");
}

#[tokio::test(flavor = "current_thread")]
async fn higher_stacking_context_covers_in_flow_scrollbar_paint_and_input() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/overlay-scrollbar-stacking.html")?,
        );
        let vm = page.vm_mut();
        vm.set_scrollbars_hidden(false);
        vm.eval(r#"
document.head.innerHTML = `<style>
    html, body { margin: 0; background: white }
    #scroller { width: 200px; height: 100px; overflow: auto; scrollbar-color: red transparent }
    #content { height: 500px; background: lime }
    #overlay { position: absolute; left: 190px; top: 0; width: 10px; height: 12px;
               z-index: 10; background: blue }
</style>`;
document.body.innerHTML = `<div id="scroller"><div id="content"></div></div><div id="overlay"></div>`;
window.mouseDownTargets = [];
document.addEventListener("mousedown", event => mouseDownTargets.push(event.target.id));
"#)?;

        for outline in ["none", "1px solid magenta"] {
            vm.eval(&format!(
                "document.getElementById('content').style.outline = '{outline}'"
            ))?;
            let snapshot = vm
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(240, 120, 1.0))?
                .expect("overlay scrollbar stacking layout");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            let pixel = |y: u32| {
                let offset = ((y * image.width + 196) * 4) as usize;
                &image.rgba[offset..offset + 4]
            };
            assert_eq!(pixel(8), &[0, 0, 255, 255], "covered thumb with outline {outline}");
            assert_eq!(pixel(16), &[255, 0, 0, 255], "exposed thumb with outline {outline}");
        }

        #[cfg(feature = "devtools")]
        for (start_y, thumb_drag) in [(8.0, false), (16.0, true)] {
            for (event, y, button, buttons) in [
                ("mousedown", start_y, 0, 1),
                ("mousemove", start_y + 40.0, -1, 1),
                ("mouseup", start_y + 40.0, 0, 0),
            ] {
                vm.dispatch_mouse_event_at_point(
                    196.0, y, event, button, Some(buttons), 0.0, 0.0,
                )?;
            }
            let scroll_top = vm.eval("document.getElementById('scroller').scrollTop")?
                .parse::<f64>()?;
            assert_eq!(scroll_top > 0.0, thumb_drag, "drag from y={start_y}, scrollTop={scroll_top}");
            assert_eq!(vm.eval("mouseDownTargets.join(',')")?, "overlay");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("in-flow scrollbar stacking fixture");
}

#[tokio::test(flavor = "current_thread")]
async fn overlay_scrollbar_paints_above_outlines_in_its_paint_scope() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/overlay-scrollbar-outline.html")?,
        );
        let vm = page.vm_mut();
        vm.set_scrollbars_hidden(false);
        vm.eval(
            r#"
document.head.innerHTML = `<style>
    html, body { margin: 0; background: white }
    #scroller { position: relative; width: 200px; height: 100px;
                overflow: auto; scrollbar-color: red transparent }
    #content { height: 500px; background: lime;
               outline: 12px solid magenta; outline-offset: -12px }
</style>`;
document.body.innerHTML = `<div id="scroller"><div id="content"></div></div>`;
"#,
        )?;

        for z_index in ["auto", "0"] {
            vm.eval(&format!(
                "document.getElementById('scroller').style.zIndex = '{z_index}'"
            ))?;
            let snapshot = vm
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(240, 120, 1.0))?
                .expect("outlined scrollport layout");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            let pixel = |x: u32| {
                let offset = ((16 * image.width + x) * 4) as usize;
                &image.rgba[offset..offset + 4]
            };
            assert_eq!(
                pixel(190),
                &[255, 0, 255, 255],
                "visible outline at z-index {z_index}"
            );
            assert_eq!(
                pixel(196),
                &[255, 0, 0, 255],
                "thumb covers outline at z-index {z_index}"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("overlay scrollbar outline fixture");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn scrollbar_emulation_republishes_frames_hit_targets_and_screencast_pixels() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/scrollbar-emulation.html")?,
        );
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width:800,inner_height:600,device_pixel_ratio:1.0,..Default::default()
        }))?;
        page.vm_mut().eval(r#"
document.body.style.margin='0';
document.body.innerHTML=`<div style='width:100vw;height:2000px;background:lime'></div>
<div id=scroller style='position:absolute;top:0;width:200px;height:100px;overflow:scroll'>
<div style='width:400px;height:300px;background:red'></div></div>
<iframe id=child style='position:absolute;left:0;top:160px;width:300px;height:150px;border:0'></iframe>`;
const childDoc=document.getElementById('child').contentDocument;
childDoc.body.style.margin='0';
childDoc.body.innerHTML='<div style="width:100vw;height:2000px"></div>';
'installed'
"#)?;
        let crate::runtime::RendererCaptureScreencastFrameReply::Captured(initial) =
            page.capture_screencast_frame(viewport_screencast_request(None))?
        else { panic!("initial screencast frame"); };
        let metrics = "JSON.stringify([document.documentElement.clientWidth,scroller.clientWidth,scroller.clientHeight,document.getElementById('child').contentDocument.documentElement.clientWidth])";
        assert_eq!(page.vm_mut().eval(metrics)?,"[800,200,100,300]");
        let initial_pixels = moli_image::decode_png(&initial.image.bytes)?;
        let edge = ((100 * initial_pixels.width + 795) * 4) as usize;
        assert_ne!(&initial_pixels.rgba[edge..edge+4],[0,255,0,255]);

        page.set_scrollbars_hidden(true)?;
        assert_eq!(page.vm_mut().eval(metrics)?,"[800,200,100,300]");
        let crate::runtime::RendererCaptureScreencastFrameReply::Captured(hidden) =
            page.capture_screencast_frame(viewport_screencast_request(Some(initial.visual_state)))?
        else { panic!("scrollbar visibility must invalidate the screencast token"); };
        let pixels = moli_image::decode_png(&hidden.image.bytes)?;
        assert_eq!(&pixels.rgba[edge..edge+4],[0,255,0,255]);
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        assert!(host.borrow().with_latest_layout_tree_for_document(host.borrow().document_handle(),|tree| {
            assert!(tree.scrollbar_hit_test(moli_layout::LayoutPoint::new(795.0,100.0)).is_none());
            assert!(tree.scrollbar_hit_test(moli_layout::LayoutPoint::new(196.0,20.0)).is_none());
        }).is_some());
        page.set_scrollbars_hidden(true)?;
        assert_eq!(
            page.capture_screencast_frame(viewport_screencast_request(Some(hidden.visual_state.clone())))?,
            crate::runtime::RendererCaptureScreencastFrameReply::Unchanged,
        );
        page.set_scrollbars_hidden(false)?;
        assert_eq!(page.vm_mut().eval(metrics)?,"[800,200,100,300]");
        let crate::runtime::RendererCaptureScreencastFrameReply::Captured(restored) =
            page.capture_screencast_frame(viewport_screencast_request(Some(hidden.visual_state.clone())))?
        else { panic!("restoring scrollbars must capture a fresh frame"); };
        assert_ne!(restored.visual_state,hidden.visual_state);
        let pixels = moli_image::decode_png(&restored.image.bytes)?;
        assert_ne!(&pixels.rgba[edge..edge+4],[0,255,0,255]);
        assert!(host.borrow().with_latest_layout_tree_for_document(host.borrow().document_handle(),|tree| {
            assert!(tree.scrollbar_hit_test(moli_layout::LayoutPoint::new(795.0,100.0)).is_some());
        }).is_some());
        Ok::<_,anyhow::Error>(())
    }).await.expect("scrollbar emulation updates all visual surfaces");
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_scrollbars_preserve_geometry_scrolling_and_computed_css_in_all_frames() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/hidden-scrollbars.html")?,
        );
        page.vm_mut().set_scrollbars_hidden(true);
        page.vm_mut().set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 1280,
            inner_height: 720,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page.vm_mut().eval(r#"
document.head.innerHTML = `<style>
html,body { margin:0; padding:0; }
html { scrollbar-width:auto !important; }
#viewport { width:100vw; height:2000px; background:rgb(0,255,0); }
.scroller { position:absolute; top:0; width:200px; height:100px; overflow:scroll;
  scrollbar-width:auto !important; scrollbar-color:red blue; }
.content { width:400px; height:300px; background:red; }
#auto { left:0; }
#thin { left:220px; direction:rtl; scrollbar-width:thin !important; }
#vertical { left:440px; writing-mode:vertical-rl; }
#shadow-host { position:absolute; left:660px; top:0; }
#pseudo { position:absolute; left:880px; top:0; }
#pseudo::before { content:''; display:block; width:200px; height:100px; overflow:scroll;
  scrollbar-color:blue blue; background:red; }
iframe { position:absolute; left:0; top:180px; width:300px; height:200px; border:0; }
</style>`;
document.body.innerHTML = `<div id=viewport></div>
<div id=auto class=scroller><div class=content></div></div>
<div id=thin class=scroller><div class=content></div></div>
<div id=vertical class=scroller><div class=content></div></div>
<div id=shadow-host></div><div id=pseudo></div><iframe id=frame></iframe>`;
const shadow = document.getElementById('shadow-host').attachShadow({mode:'open'});
shadow.innerHTML = `<div id=scroller style='width:200px;height:100px;overflow:auto'>
  <div style='width:400px;height:300px;background:red'></div></div>`;
const child = document.getElementById('frame').contentDocument;
child.documentElement.style.cssText = 'scrollbar-width:thin';
child.body.style.margin = '0';
child.body.innerHTML = `<div style='width:100vw;height:2000px'></div>
  <iframe id=nested style='position:absolute;left:0;top:0;width:120px;height:80px;border:0'></iframe>`;
const nested = child.getElementById('nested').contentDocument;
nested.body.style.margin = '0';
nested.body.innerHTML = `<div style='width:100vw;height:2000px'></div>`;
'installed'
"#)?;
        page.vm_mut().sync_live_document_style_sources();
        let snapshot = page.vm_mut().screenshot_layout_snapshot(
            moli_layout::PaintViewport::new(1280, 720, 1.0),
        )?.expect("fixture layout");
        {
            let host = page.vm().context_host_weak_for_test().upgrade().expect("context host");
            let host = host.borrow();
            assert!(host.with_latest_layout_tree_for_document(host.document_handle(), |tree| {
                for (x, y) in [(196.0, 30.0), (1276.0, 30.0), (1076.0, 30.0)] {
                    assert!(tree.scrollbar_hit_test(moli_layout::LayoutPoint::new(x, y)).is_none());
                }
            }).is_some());
        }
        let image = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let offset = ((y * image.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&image.rgba[offset..offset + 4]).unwrap()
        };
        assert_eq!(pixel(1276, 200), [0, 255, 0, 255], "viewport has no scrollbar paint");
        assert_eq!(pixel(196, 70), [255, 0, 0, 255], "element has no scrollbar paint");
        assert_eq!(pixel(1076, 70), [255, 0, 0, 255], "pseudo has no scrollbar paint");

        let metrics: serde_json::Value = serde_json::from_str(&page.vm_mut().eval(r#"JSON.stringify({
  root: [innerWidth, document.documentElement.clientWidth, document.documentElement.scrollWidth],
  elements: ['auto','thin','vertical'].map(id => {
    const e = document.getElementById(id);
    return [e.clientWidth,e.clientHeight,e.clientLeft,e.clientTop,e.scrollWidth,e.scrollHeight];
  }),
  shadow: (() => {
    const e = document.getElementById('shadow-host').shadowRoot.getElementById('scroller');
    return [e.clientWidth,e.clientHeight,e.scrollWidth,e.scrollHeight];
  })(),
  frames: (() => {
    const child = document.getElementById('frame').contentDocument;
    const nested = child.getElementById('nested').contentDocument;
    return [child.documentElement.clientWidth,child.documentElement.scrollWidth,
      nested.documentElement.clientWidth,nested.documentElement.scrollWidth];
  })(),
  css: [getComputedStyle(document.getElementById('auto')).scrollbarWidth,
    getComputedStyle(document.getElementById('thin')).scrollbarWidth,
    getComputedStyle(document.getElementById('auto')).scrollbarGutter]
})"#)?)?;
        assert_eq!(metrics, json!({
            "root": [1280,1280,1280],
            "elements": [[200,100,0,0,400,300],[200,100,0,0,400,300],[200,100,0,0,400,300]],
            "shadow": [200,100,400,300],
            "frames": [300,300,120,120],
            "css": ["auto","thin","auto"]
        }));
        let scroll = page.vm_mut().eval(r#"
const scroller = document.getElementById('auto');
scroller.scrollLeft = 20;
scroller.scrollTop = 40;
window.scrollTo(0,100);
JSON.stringify([scroller.scrollLeft,scroller.scrollTop,scrollY])
"#)?;
        assert_eq!(scroll, "[20,40,100]");
        page.vm_mut().eval("document.documentElement.style.scrollbarGutter = 'stable both-edges'")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(
            page.vm_mut().eval(r#"JSON.stringify([
                document.documentElement.clientWidth,
                document.documentElement.getBoundingClientRect().width,
                getComputedStyle(document.documentElement).scrollbarGutter
            ])"#)?,
            r#"[1280,1280,"stable both-edges"]"#,
            "stable gutters retain their computed value with overlay geometry"
        );
        page.vm_mut().eval("document.documentElement.style.scrollbarGutter = 'auto'")?;
        page.vm_mut().eval("document.getElementById('viewport').style.width = '1400px'")?;
        page.vm_mut().publish_layout_for_test()?;
        assert_eq!(page.vm_mut().eval("JSON.stringify([document.documentElement.clientWidth,document.documentElement.scrollWidth])")?, "[1280,1400]", "real horizontal overflow remains observable");
        Ok::<_, anyhow::Error>(())
    }).await.expect("hidden scrollbar layout");
}
