use super::*;
use moli_layout::{PaintCaptureRequest, PaintRect, PaintViewport};
use moli_page_types::LayoutPolicy;

#[tokio::test(flavor = "current_thread")]
async fn backdrop_sampling_respects_roots_paint_order_and_dynamic_changes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/panels")?,
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut().eval(
                r#"
document.head.innerHTML = `<style>
body { margin: 0; width: 576px; background: red }
section { position: relative; float: left; width: 96px; height: 80px }
div { position: absolute; inset: 0 }
i { position: absolute; inset: 8px 16px; backdrop-filter: invert(1) }
b { position: absolute; top: 24px; left: 24px; width: 16px; height: 16px; background: blue }
.split { background: linear-gradient(to right, black 50%, white 50%) }
.split i, .edge i { backdrop-filter: blur(6px) }
.edge div { inset: 8px 16px; background: lime; border-left: 2px solid black }
.overlap i:first-child { left: 8px; right: 32px }
.overlap i:last-child { left: 32px; right: 8px }
.round i { border-radius: 24px }
.round b { left: -12px }
</style>`;
document.body.innerHTML = `
<section><div id=parentBox><i><b></b></i></div></section>
<section><div style="transform: translateX(4px)"><i></i></div></section>
<section><div style="z-index: 0"><i></i></div></section>
<section><div style="isolation: isolate"><i></i></div></section>
<section><div style="opacity: .5"><i></i></div></section>
<section><div style="filter: brightness(1)"><i></i></div></section>
<section class="split"><i><b></b></i></section>
<section class="edge"><div></div><i></i></section>
<section class="overlap"><i></i><i></i></section>
<section class="round"><i><b></b></i></section>
<section><i style="backdrop-filter: invert(1) brightness(.5)"></i></section>
<section><i style="opacity: .5"></i></section>`;
globalThis.box = document.getElementById('parentBox');
globalThis.panel = box.firstElementChild;
"#,
            )?;
            let capture = |page: &mut PageVm, dpr| {
                let snapshot = page
                    .vm_mut()
                    .screenshot_layout_snapshot(PaintViewport::new(576, 160, dpr))?
                    .expect("panels");
                Ok::<_, anyhow::Error>(moli_paint::raster_snapshot(&snapshot)?)
            };
            let red = [255, 0, 0, 255];
            let cyan = [0, 255, 255, 255];
            let blue = [0, 0, 255, 255];
            for dpr in [1., 1.5, 2.] {
                let image = capture(&mut page, dpr)?;
                let pixel = |x: usize, y: usize| {
                    let scaled = |v| (v as f32 * dpr) as usize;
                    let at = (scaled(y) * image.width as usize + scaled(x)) * 4;
                    <[u8; 4]>::try_from(&image.rgba[at..at + 4]).unwrap()
                };
                for i in 0..6 {
                    assert_eq!(
                        pixel(96 * i + 26, 40),
                        if i < 4 { cyan } else { red },
                        "{policy:?} {dpr} root {i}"
                    );
                }
                let left = pixel(47, 96)[0];
                let right = pixel(48, 96)[0];
                assert!(left > 80 && left < right && right < 180);
                assert_eq!(pixel(48, 120), blue);
                assert_eq!(pixel(111, 120), red);
                let edge = pixel(112, 120);
                assert_eq!((edge[0], edge[2]), (0, 0));
                assert!((140..=230).contains(&edge[1]));
                assert_eq!(pixel(218, 120), cyan);
                assert_eq!(pixel(240, 120), red);
                assert_eq!(pixel(260, 120), cyan);
                assert_eq!(pixel(305, 89), red);
                assert_eq!(pixel(314, 120), cyan);
                assert_eq!(pixel(298, 120), blue);
                assert_eq!(pixel(410, 120), [0, 128, 128, 255]);
                assert_eq!(pixel(506, 120), [127, 128, 128, 255]);
            }
            for (script, expected) in [
                ("box.style.opacity='.5'", red),
                ("box.style.opacity='1'", cyan),
                ("box.style.willChange='mask-image'", red),
                ("box.style.willChange='isolation'", cyan),
                ("box.style.willChange='mask'", red),
                // The escaped comma belongs to one custom identifier.
                (r"box.style.willChange='isolation, foo\\,mask'", cyan),
                ("box.style.willChange='auto'", cyan),
                ("panel.remove()", red),
                ("box.append(panel)", cyan),
                // The inner panel can invert local ink, but cannot sample
                // the red page again through the parent's filtered image.
                ("box.style.backdropFilter='invert(1)'", cyan),
                ("box.style.backgroundColor='lime'", [255, 0, 255, 255]),
                ("box.style.cssText=''", cyan),
                ("panel.style.backdropFilter='none'", red),
            ] {
                page.vm_mut().eval(script)?;
                let image = capture(&mut page, 1.)?;
                let at = (40 * image.width as usize + 26) * 4;
                assert_eq!(image.rgba[at..at + 4], expected, "{policy:?} {script}");
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("backdrop sampling");
}

#[tokio::test(flavor = "current_thread")]
async fn large_backdrop_blur_keeps_both_halves_of_a_narrow_panel_balanced() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/narrow-panel")?,
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut().eval(
                r#"
document.body.style.cssText = "margin: 0; background: white";
document.body.innerHTML = `
<div style="width: 129px; height: 64px; background: black"></div>
<div style="position: absolute; inset: 0 auto auto 0; width: 258px; height: 64px;
            backdrop-filter: blur(532px)"></div>`;
"#,
            )?;
            let snapshot = page
                .vm_mut()
                .screenshot_layout_snapshot(PaintViewport::new(258, 64, 1.))?
                .expect("narrow panel");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            // The first reduction is 129px wide. Both edges should converge
            // to the same mid-grey even after several more odd-sized levels.
            assert_eq!(image.rgba.len(), 258 * 64 * 4);
            for pixel in image.rgba.as_chunks::<4>().0 {
                assert!(
                    pixel[..3].iter().all(|v| v.abs_diff(128) <= 3) && pixel[3] == 255,
                    "{policy:?}: {pixel:?}"
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("large backdrop blur");
}

#[tokio::test(flavor = "current_thread")]
async fn cropped_backdrop_keeps_earlier_panel_inputs_and_ancestor_overflow_clips() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/crop")?,
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut().eval(
                r#"
document.head.innerHTML = `<style>
body { margin: 0; background: linear-gradient(to right, black 45%, white 45%); height: 80px }
section { position: relative; width: 92px; height: 40px; overflow: hidden }
i { position:absolute; width: 52px; height: 60px; left: 16px; backdrop-filter: blur(6px) }
i+i { left: 52px; backdrop-filter: blur(4px) invert(1) }
</style>`;
document.body.innerHTML = '<section><i></i><i></i></section>';
"#,
            )?;
            let capture = |page: &mut PageVm, request| {
                page.vm_mut()
                    .paint_layout_snapshot_with_capture(
                        PaintViewport::new(120, 80, 1.),
                        moli_layout::LayoutFlushReason::Screenshot,
                        request,
                        crate::native_bridge::LayoutPublicationRequest::Screen,
                        None,
                    )
                    .map(|result| result.expect("clipped panels"))
            };
            let full =
                moli_paint::raster_snapshot(&capture(&mut page, PaintCaptureRequest::viewport())?)?;
            let part = capture(
                &mut page,
                PaintCaptureRequest::page_clip(PaintRect::new(69., 10., 6., 10.), 1.),
            )?;
            let crop = part
                .raster_crop
                .expect("a panel outside the requested slice feeds the blur");
            assert!(crop.x >= 53);
            let image = moli_paint::raster_snapshot(&part)?;
            for y in 0..10 {
                let src = ((crop.y + y) * image.width + crop.x) as usize * 4;
                let dst = ((10 + y) * full.width + 69) as usize * 4;
                assert_eq!(&image.rgba[src..src + 24], &full.rgba[dst..dst + 24]);
            }
            let at = (45 * full.width as usize + 80) * 4;
            assert_eq!(full.rgba[at..at + 4], [255; 4]);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("backdrop crop");
}

#[tokio::test(flavor = "current_thread")]
async fn backdrop_filter_respects_visibility_overflow_and_the_panels_own_layers() {
    use moli_layout::{PaintFilter, PaintFragment};
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/backdrop-roots")?,
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut().eval(
                r#"
document.head.innerHTML = `<style>
html, body { margin: 0; background: red }
div, b { position: absolute }
#box { left: 10px; top: 10px; width: 40px; height: 40px }
#glass { left: 0; top: 0; width: 100px; height: 40px; backdrop-filter: invert(1) }
b { visibility: visible; width: 4px; height: 4px; background: blue }
</style>`;
document.body.innerHTML = '<div id=box><div id=glass><b></b></div></div>';
"#,
            )?;
            let capture = |page: &mut PageVm| {
                page.vm_mut()
                    .screenshot_layout_snapshot(PaintViewport::new(120, 60, 1.))
                    .map(|snapshot| snapshot.expect("backdrop fixture"))
            };
            let red = [255, 0, 0, 255];
            let cyan = [0, 255, 255, 255];
            for (parent, panel, count, inside, outside) in [
                ("", "", 1, cyan, cyan),
                // The visible child keeps the hidden stacking context in the paint plan.
                ("", "visibility:hidden", 0, red, red),
                ("overflow:hidden", "", 1, cyan, red),
                ("clip-path:inset(0)", "", 1, red, red),
                ("backdrop-filter:brightness(1)", "", 2, red, red),
                // The panel's own foreground filter also inverts its sampled backdrop.
                ("", "filter:invert(1);opacity:.5", 1, red, red),
                ("", "backdrop-filter:none", 0, red, red),
            ] {
                page.vm_mut().eval(&format!(
                    "box.style.cssText='{parent}';glass.style.cssText='{panel}'"
                ))?;
                let snapshot = capture(&mut page)?;
                let readers = snapshot
                    .fragments
                    .iter()
                    .filter(|f| matches!(f, PaintFragment::Backdrop { .. }))
                    .count();
                assert_eq!(readers, count, "{policy:?} {parent} {panel}");
                let image = moli_paint::raster_snapshot(&snapshot)?;
                for (x, expected) in [(30, inside), (80, outside)] {
                    let i = (30 * image.width as usize + x) * 4;
                    assert_eq!(
                        image.rgba[i..i + 4],
                        expected,
                        "{policy:?} {parent} {panel} x={x}"
                    );
                }
                if panel == "visibility:hidden" {
                    let i = (12 * image.width as usize + 12) * 4;
                    assert_eq!(image.rgba[i..i + 4], [0, 0, 255, 255]);
                }
            }

            page.vm_mut().eval(
                "glass.style.cssText='opacity:.5;filter:invert(1);\
                 backdrop-filter:blur(3px) drop-shadow(1px 1px red) saturate(2)'",
            )?;
            let snapshot = capture(&mut page)?;
            let filters = snapshot
                .fragments
                .iter()
                .find_map(|f| match f {
                    PaintFragment::Backdrop { filters, .. } => Some(filters.as_ref()),
                    _ => None,
                })
                .expect("one backdrop chain");
            assert!(matches!(
                filters,
                [
                    PaintFilter::Blur(3.),
                    PaintFilter::DropShadow { .. },
                    PaintFilter::Saturate(2.)
                ]
            ));
            moli_paint::raster_snapshot(&snapshot)?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("backdrop roots and visibility");
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_skips_over_budget_backdrops_only_for_the_affected_frame() {
    use crate::runtime::{RendererCaptureScreenshotReply, RendererCaptureScreenshotRequest};
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/backdrop-budget")?,
        );
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 1024,
            inner_height: 1024,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
body { margin: 0; background: red }
i, b { position: absolute; inset: 0 }
i { backdrop-filter: invert(1) }
b { width: 20px; height: 20px; background: lime }
</style>`;
document.body.innerHTML = '<i></i>'.repeat(65) + '<b></b>';
"#,
        )?;
        // 65 full-frame RGBA surfaces exceed the 256 MiB budget. The red
        // canvas and foreground remain available, and the next frame can fit.
        for (script, expected) in [
            ("", [255, 0, 0, 255]),
            (
                "document.querySelectorAll('i+i').forEach(e=>e.remove())",
                [0, 255, 255, 255],
            ),
        ] {
            page.vm_mut().eval(script)?;
            let RendererCaptureScreenshotReply::Captured(frame) =
                page.capture_screenshot(RendererCaptureScreenshotRequest::viewport_png())?
            else {
                panic!("expected screenshot")
            };
            let image = moli_image::decode_png(&frame.bytes)?;
            assert_eq!(image.rgba[..4], [0, 255, 0, 255]);
            assert_eq!(image.rgba[400..404], expected);
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("bounded backdrop screenshot");
}
