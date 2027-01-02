use super::*;
use moli_page_types::LayoutPolicy;

const SVG_PUBLICATION_FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/inline-svg-layout-publication.js"
));

#[tokio::test(flavor = "current_thread")]
async fn basic_inline_svg_uses_one_typed_shape_for_paint_and_geometry() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-shape.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 220,
            inner_height: 120,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="200" height="100" viewBox="0 0 100 50">' +
                '<rect id="shape" x="4" y="3" width="10" height="6" fill="lime" style="width: 12px"/>' +
                '</svg>';
        "#)?;

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(220, 120, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let pixel = (y * raster.width as usize + x) * 4;
            &raster.rgba[pixel..pixel + 4]
        };
        assert_eq!(pixel(23, 10), [0, 255, 0, 255]);
        assert_eq!(pixel(35, 10), [255, 255, 255, 255]);
        assert_eq!(
            page_vm.vm_mut().eval(r#"
                const shape = document.getElementById('shape');
                const client = shape.getBoundingClientRect();
                JSON.stringify([client.x, client.y, client.width, client.height,
                    shape.getBBox().width, shape.width.baseVal.value])
            "#)?,
            "[8,6,24,12,12,10]"
        );

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("basic SVG paint and geometry should consume the typed native input");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_gradients_use_native_source_color_and_geometry() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-gradient.html")?,
        );
        page_vm.vm_mut().eval(
            r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="60" height="20" style="color:blue">' +
                '<defs color="red"><linearGradient id="stops"><stop stop-color="currentColor"/>' +
                '<stop offset="100%" stop-color="blue"/></linearGradient>' +
                '<linearGradient id="paint" href="#stops" x1="0%" x2="100%"/>' +
                '<radialGradient id="radial"><stop stop-color="currentColor"/>' +
                '<stop offset="1" stop-color="green"/></radialGradient></defs>' +
                '<rect width="30" height="20" fill="url(#paint)"/>' +
                '<rect x="30" width="30" height="20" fill="url(#radial)"/></svg>';
        "##,
        )?;

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 20, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let pixel = (y * raster.width as usize + x) * 4;
            &raster.rgba[pixel..pixel + 4]
        };
        let left = pixel(2, 10);
        let right = pixel(27, 10);
        let center = pixel(45, 10);
        let edge = pixel(58, 10);
        assert!(
            left[0] > left[2] && right[0] < right[2],
            "{left:?} {right:?}"
        );
        assert!(
            center[0] > center[1] && edge[0] < edge[1],
            "{center:?} {edge:?}"
        );

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("gradient definitions stay in the native SVG tree");
}

#[tokio::test(flavor = "current_thread")]
async fn simple_inline_svg_text_shares_shaping_with_geometry_and_paint() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-text.html")?,
        );

        assert_eq!(
            page_vm.vm_mut().eval(
                r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="100" height="52" style="font:20px sans-serif">' +
                '<text id="wide" x="50" y="23" text-anchor="middle" fill="red">MMM</text>' +
                '<text id="narrow" x="50" y="47" text-anchor="middle" fill="blue">iii</text>' +
                '<text id="hidden" x="5" y="23" visibility="hidden" fill="lime">WWW</text></svg>';
            const wide = document.getElementById('wide');
            const narrow = document.getElementById('narrow');
            const bounds = wide.getBBox();
            JSON.stringify([wide.getComputedTextLength() > narrow.getComputedTextLength(),
                Math.abs(bounds.x + bounds.width * 0.5 - 50) < 0.01,
                Math.abs(bounds.width - wide.getComputedTextLength()) < 0.01]);
        "#
            )?,
            "[true,true,true]"
        );
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 52, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let (pixels, _) = raster.rgba.as_chunks::<4>();
        assert!(pixels.contains(&[255, 0, 0, 255]));
        assert!(pixels.contains(&[0, 0, 255, 255]));
        assert!(!pixels.contains(&[0, 255, 0, 255]));

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG geometry and paint use the same shaped glyphs");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_spans_share_paint_and_range_geometry() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-tspan.html")?,
        );
        let vm = page_vm.vm_mut();

        assert_eq!(vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="100" height="44" style="display:block;font:20px sans-serif">' +
                '<text id="line" x="50" y="30" text-anchor="middle"><tspan id="wide" fill="red">MM</tspan>' +
                '<tspan id="narrow" style="font-size:28px;fill:blue">ii</tspan></text></svg>';
            const wide = document.getElementById('wide');
            const narrow = document.getElementById('narrow');
            const line = document.getElementById('line');
            const a = wide.getBBox(), b = narrow.getBBox();
            const r = wide.getBoundingClientRect();
            const near = (a,b) => Math.abs(a-b) < .02;
            JSON.stringify([a.width > b.width, a.height < b.height,
                near(a.x + a.width, b.x), near(a.width,r.width),
                near(wide.getComputedTextLength()+narrow.getComputedTextLength(),line.getComputedTextLength())]);
        "##)?, "[true,true,true,true,true]");
        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 44, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let (pixels, _) = raster.rgba.as_chunks::<4>();
        assert!(pixels.contains(&[255, 0, 0, 255]));
        assert!(pixels.contains(&[0, 0, 255, 255]));

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG spans should share the native shaped text run with geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_transform_sample_preserves_clip_and_filter_rules() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/animated-svg")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `
              <style>
                @keyframes slide { from { transform: translateX(0) } to { transform: translateX(20px) } }
                rect { animation: slide 2s linear -1s paused }
                #override { filter: none }
              </style>
              <svg width="40" height="20">
                <filter id="offset" filterUnits="userSpaceOnUse" x="0" y="0" width="40" height="20">
                  <feOffset dx="16"/>
                </filter>
                <rect width="8" height="8" fill="blue" clip-path="url(#missing)"/>
                <rect id="override" y="10" width="8" height="8" fill="lime" filter="url(#offset)"/>
                <rect y="10" width="8" height="8" fill="red" filter="url(#offset)"/>
              </svg>`;
        "##)?;
        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(40, 20, 1.0))?
            .expect("animated SVG should paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        // A missing clip leaves the transformed shape visible. Only the
        // rectangle without the CSS override should get the extra offset.
        assert_eq!(pixel(14, 4), [0, 0, 255, 255]);
        assert_eq!(pixel(14, 14), [0, 255, 0, 255]);
        assert_eq!(pixel(30, 14), [255, 0, 0, 255]);
        Ok::<_, anyhow::Error>(())
    }).await.expect("transform sampling should preserve SVG presentation rules");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_gaussian_blur_uses_the_native_filter_region() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-filter.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="50" height="32">' +
                '<defs><filter id="blur" filterUnits="userSpaceOnUse" x="9" y="5" width="18" height="22">' +
                '<feGaussianBlur stdDeviation="3"/></filter></defs>' +
                '<rect id="target" x="10" y="8" width="15" height="16" fill="red" filter="url(#blur)"/>' +
                '<rect x="31" y="8" width="15" height="16" fill="blue" filter="url(#blur)" style="filter:none"/></svg>';
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(50, 32, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(8, 15), [255, 255, 255, 255]);
        assert_eq!(pixel(28, 15), [255, 255, 255, 255]);
        assert!(pixel(9, 15)[1] > 40 && pixel(9, 15)[1] < 235);
        assert!(pixel(17, 15)[1] < 45);
        assert_eq!(pixel(35, 15), [0, 0, 255, 255]);
        assert_eq!(page_vm.vm_mut().eval("String(document.getElementById('target').getBBox().width)")?, "15");

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG blur should use its filter region and native paint layers");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_uses_native_drop_shadow_and_saturate_primitives() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-primitives.html")?,
        );
        page_vm.vm_mut().eval(
            r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="48" height="28" style="display:block">
              <defs color="lime">
                <filter id="shadow" filterUnits="userSpaceOnUse" x="0" y="0" width="32" height="26">
                  <feDropShadow dx="8" dy="3" stdDeviation="1" flood-color="currentColor"/>
                </filter>
                <filter id="gray" color-interpolation-filters="sRGB">
                  <feColorMatrix type="saturate" values="0"/>
                </filter>
              </defs>
              <rect x="2" y="2" width="12" height="14" fill="red" filter="url(#shadow)"/>
              <rect x="30" y="2" width="14" height="14" fill="red" filter="url(#gray)"/>
            </svg>`;
        "##,
        )?;

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(48, 28, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(5, 6), [255, 0, 0, 255]);
        let shadow = pixel(18, 12);
        assert!(shadow[1] > 240 && shadow[0] < 15 && shadow[2] < 15);
        let gray = pixel(36, 8);
        assert!((52..=56).contains(&gray[0]));
        assert_eq!(gray, [gray[0], gray[0], gray[0], 255]);

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG filter primitives should sample typed source styles and region geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_luminance_mask_uses_the_composited_resource_scene() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-mask-scene.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="48" height="24" style="display:block">
              <defs><mask id="pane" maskContentUnits="objectBoundingBox">
                <g><rect width="1" height="1" fill="white"/>
                   <rect x=".3" y=".3" width=".4" height=".4" fill="black"/></g>
              </mask></defs>
              <rect x="2" y="2" width="18" height="18" fill="red" mask="url(#pane)"/>
              <rect x="26" y="2" width="18" height="18" fill="blue" mask="url(#pane)" style="mask-mode:alpha"/>
            </svg>`;
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(48, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(5, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(11, 11), [255, 255, 255, 255]);
        assert_eq!(pixel(29, 5), [0, 0, 255, 255]);
        assert_eq!(pixel(35, 11), [0, 0, 255, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("luminance masks should convert the completed SVG resource to alpha");
}

#[tokio::test(flavor = "current_thread")]
async fn html_inside_an_svg_resource_has_no_layout() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let html = |attribute: &str| {
            format!(
                r#"<foreignObject width="200" height="100">
                     <div style="height:100px;background:white">
                       <svg width="200" height="100" style="display:block">
                         <path d="M0 0H200V100H0Z" fill="white" {attribute}/>
                       </svg>
                     </div>
                   </foreignObject>"#
            )
        };
        let black: [u8; 4] = [0, 0, 0, 255];
        let lime: [u8; 4] = [0, 255, 0, 255];
        let mask = r##"mask="url(#a)""##;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            for (case, resources, attribute, expected) in [
                (
                    "mask that uses itself",
                    format!(r#"<mask id="a">{}</mask>"#, html(mask)),
                    mask,
                    [black, black],
                ),
                (
                    "two masks that use each other",
                    format!(
                        r#"<mask id="a"><g>{}</g></mask><mask id="b">{}</mask>"#,
                        html(r##"mask="url(#b)""##),
                        html(mask)
                    ),
                    mask,
                    [black, black],
                ),
                (
                    "pattern that uses itself",
                    format!(
                        r#"<pattern id="a" width="1" height="1">{}</pattern>"#,
                        html(r##"stroke="url(#a)""##)
                    ),
                    r##"style="fill:url(#a)""##,
                    [black, black],
                ),
                (
                    "marker that uses itself",
                    format!(
                        r#"<marker id="a">{}</marker>"#,
                        html(r##"marker-mid="url(#a)""##)
                    ),
                    r##"marker-mid="url(#a)""##,
                    [lime, lime],
                ),
                (
                    "mask without a cycle",
                    format!(
                        r#"<mask id="a"><rect width="60" height="100" fill="white"/>{}</mask>"#,
                        html("")
                    ),
                    mask,
                    [lime, black],
                ),
            ] {
                let mut page = test_page_vm_with_loader_and_document_url(
                    &loader,
                    Vec::new(),
                    Url::parse("https://example.com/svg-resource-html.html")?,
                );
                page.vm_mut().set_layout_policy(policy);
                page.vm_mut().eval(&format!(
                    r#"document.body.style.cssText = "margin:0;background:black";
                       document.body.innerHTML = `<svg width="200" height="100" style="display:block">
                           {resources}
                           <path d="M20 20H120V80H20Z" fill="lime" {attribute}/>
                       </svg>`;"#
                ))?;

                let snapshot = page
                    .vm_mut()
                    .screenshot_layout_snapshot(moli_layout::PaintViewport::new(200, 100, 1.0))?
                    .expect("resource paint");
                let image = moli_paint::raster_snapshot(&snapshot)?;
                let pixel = |x: usize| {
                    let at = (50 * image.width as usize + x) * 4;
                    <[u8; 4]>::try_from(&image.rgba[at..at + 4]).expect("RGBA pixel")
                };

                assert_eq!([pixel(40), pixel(100)], expected, "{policy:?} {case}");
            }
        }

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("HTML in SVG resources should have no layout");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_mask_uses_native_geometry_and_mask_mode() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-mask.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="60" height="24" style="display:block">
                <defs color="white">
                    <mask id="light" maskContentUnits="objectBoundingBox">
                        <rect width=".5" height="1" fill="currentColor"/>
                    </mask>
                    <mask id="black" maskContentUnits="objectBoundingBox">
                        <rect width=".5" height="1" fill="black"/>
                    </mask>
                </defs>
                <rect id="target" x="2" y="2" width="16" height="18" fill="red" mask="url(#light)"/>
                <rect x="22" y="2" width="16" height="18" fill="green" mask="url(#black)"/>
                <rect x="42" y="2" width="16" height="18" fill="blue" mask="url(#black)" style="mask-mode:alpha"/>
            </svg>`;
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| {
            let at = (10 * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(5), [255, 0, 0, 255]);
        assert_eq!(pixel(14), [255, 255, 255, 255]);
        assert_eq!(pixel(25), [255, 255, 255, 255]);
        assert_eq!(pixel(45), [0, 0, 255, 255]);
        assert_eq!(pixel(54), [255, 255, 255, 255]);
        assert_eq!(page_vm.vm_mut().eval("String(document.getElementById('target').getBBox().width)")?, "16");

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG mask units, inherited colors, and alpha mode should paint natively");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_foreign_object_projects_native_html_layout() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-html.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.head.innerHTML = '<style>.tile{background:green}@media (min-width:60px){.tile{background:red}}</style>';
            document.body.innerHTML = `<svg width="80" height="40" viewBox="0 0 40 20" style="display:block">
                <foreignObject id="object" x="1" y="2" width="32" height="10"
                               style="x:3px;width:20px;overflow:hidden">
                    <div class="tile" id="tile" style="width:50%;height:100%">
                        <div style="background:blue;position:absolute;left:15px;top:3px;width:10px;height:4px"></div>
                        <svg width="4" height="4" style="position:absolute;left:2px;top:1px">
                            <rect id="nested-shape" width="4" height="4" fill="lime"/>
                        </svg>
                    </div>
                </foreignObject>
            </svg>`;
        "##)?;

        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(80, 40, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(9, 6), [255, 0, 0, 255]);
        assert_eq!(pixel(12, 8), [0, 255, 0, 255]);
        assert_eq!(pixel(32, 13), [255, 255, 255, 255]);
        assert_eq!(pixel(42, 13), [0, 0, 255, 255]);
        assert_eq!(pixel(48, 13), [255, 255, 255, 255]);
        assert_eq!(vm.eval(r#"const {x,y,width,height} = document.getElementById('tile').getBoundingClientRect(); [x,y,width,height].join()"#)?, "6,4,20,20");
        assert_eq!(vm.eval(r#"String(document.getElementById('object').getBBox().width)"#)?, "20");
        assert_eq!(vm.eval(r#"const nested = document.getElementById('nested-shape').getBoundingClientRect(); [nested.x,nested.y,nested.width,nested.height].join()"#)?, "10,6,8,8");

        Ok::<_, anyhow::Error>(())
    }).await.expect("foreignObject should use native HTML layout and SVG viewport transforms");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_foreign_object_geometry_and_hit_testing_share_the_embedded_layout() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page_vm = test_page_vm_with_loader_and_document_url(
                &loader, Vec::new(), Url::parse("https://example.com/nested-svg-layout.html")?,
            );
            page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: 480, inner_height: 270, device_pixel_ratio: 1.0, ..Default::default()
            }))?;
            let vm = page_vm.vm_mut();
            vm.set_layout_policy(policy);
            vm.eval(r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `<div style="padding:10px">
                  <svg id="outer" viewBox="0 0 120 60" width="240" height="120" style="display:block">
                    <foreignObject id="foreign" x="25" y="10" width="80" height="40" overflow="hidden">
                      <div style="display:flex;width:100%;height:100%">
                        <div id="first" style="flex:none;width:50%;height:100%">HTML</div>
                        <svg viewBox="0 0 10 10" preserveAspectRatio="none" style="flex:none;width:50%;height:100%">
                          <path id="shape" d="M0 0H10V10H0Z" fill="green"/>
                        </svg>
                      </div>
                    </foreignObject>
                  </svg>
                </div>`;
                const byId = id => document.getElementById(id);
                const rect = (id = 'shape') => {
                    const r = byId(id).getBoundingClientRect();
                    return JSON.stringify([r.x, r.y, r.width, r.height]);
                };
                const hit = (x, y) => document.elementFromPoint(x, y)?.id;
            "#)?;
            assert_eq!(vm.eval("hit(160, 50)")?, "shape", "{policy:?}");
            assert_eq!(vm.eval("rect()")?, "[140,30,80,80]");
            assert_eq!(vm.eval("hit(65, 50)")?, "first");
            assert_eq!(vm.eval("document.elementsFromPoint(160, 50)[0].id")?, "shape");
            assert_eq!(vm.eval("hit(222, 50)")?, "outer");

            vm.eval("byId('foreign').setAttribute('width', '60')")?;
            if policy.is_realtime() {
                assert_eq!(vm.eval("hit(130, 50)")?, "shape");
                assert_eq!(vm.eval("rect()")?, "[120,30,60,80]");
                assert_eq!(vm.eval("rect('first')")?, "[60,30,60,80]");
                assert_eq!(vm.eval("hit(185, 50)")?, "outer");
            } else {
                assert_eq!(vm.eval("hit(130, 50)")?, "first");
                assert_eq!(vm.eval("rect()")?, "[140,30,80,80]");
            }
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG and embedded CSS publish geometry and event targets together");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_first_and_all_hits_share_paint_order_across_boxes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page_vm = test_page_vm_with_loader_and_document_url(
                &loader, Vec::new(), Url::parse("https://example.com/svg-hit-order.html")?,
            );
            let vm = page_vm.vm_mut();
            vm.set_layout_policy(policy);
            vm.eval(r##"
                document.body.style.margin = '0';
                document.body.innerHTML = `
                    <svg width="80" height="40" style="position:absolute;left:0;top:0">
                        <defs><clipPath id="crop"><rect width="20" height="40"/></clipPath></defs>
                        <rect id="base" width="80" height="40"/>
                        <g clip-path="url(#crop)">
                            <rect id="clipped" width="80" height="40"/>
                        </g>
                        <rect id="ignored" width="80" height="40" pointer-events="none"/>
                    </svg>
                    <svg width="80" height="40" style="position:absolute;left:100px;top:0">
                        <rect id="right" width="80" height="40"/>
                        <circle id="bounds" cx="10" cy="22" r="10" transform="translate(30)"
                            visibility="hidden" fill="none" pointer-events="bounding-box"/>
                        <line id="edge" x1="55" x2="65" y1="15" y2="15" stroke="red"
                            stroke-width="8" pointer-events="bounding-box"/>
                    </svg>
                    <svg width="120" height="40" style="position:absolute;left:200px;top:0">
                        <text id="runs" x="5" y="10" font-size="10" pointer-events="bounding-box">A<tspan x="85" y="32">B</tspan></text>
                    </svg>
                    <div id="overlay" style="position:absolute;left:0;top:0;width:10px;height:40px;z-index:1"></div>
                `;
                const hits = x => [
                    document.elementFromPoint(x,15)?.id,
                    document.elementsFromPoint(x,15).map(node => node.id).filter(Boolean),
                ];
            "##)?;
            assert_eq!(
                // x=132 is inside the transformed box but outside the circle.
                vm.eval("JSON.stringify([5,15,40,120,132,151].map(hits))")?,
                r#"[["overlay",["overlay","clipped","base"]],["clipped",["clipped","base"]],["base",["base"]],["right",["right"]],["bounds",["bounds","right"]],["right",["right"]]]"#,
                "{policy:?}",
            );
            assert_eq!(
                vm.eval("JSON.stringify([150,155,165,166,240].map(x => hits(x)[0]))")?,
                r#"["bounds","edge","edge","right","runs"]"#,
                "{policy:?}",
            );
            assert_eq!(vm.eval("document.elementFromPoint(160, 16).id")?, "right");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("single hits should select the first target of the full hit list");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_inline_svg_layout_context_reuses_unrelated_boxes_and_scenes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/scoped-svg-layout.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<div id="unrelated" style="width:75px">CSS paragraph</div>
              <svg width="80" height="30"><path id="dirty" d="M0 0H12V15H0Z"/></svg>
              <svg width="80" height="30"><path id="clean" d="M0 0H20V15H0Z"/></svg>`;
            const byId = id => document.getElementById(id);
            const widths = () => JSON.stringify(['dirty', 'clean', 'unrelated'].map(id => byId(id).getBoundingClientRect().width));
        "#)?;
        let solves = crate::layout_renderer::svg_solve_count();
        assert_eq!(vm.eval("widths()")?, "[12,20,75]");
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves + 2);
        let (_, passes, _, initial_metrics) = vm.layout_pass_observability_for_test();

        assert_eq!(vm.eval("byId('dirty').setAttribute('d','M0 0H26V15H0Z'); widths()")?, "[26,20,75]");
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves + 3);
        let (_, updated_passes, _, metrics) = vm.layout_pass_observability_for_test();
        if updated_passes > passes {
            let metrics = metrics.expect("retained layout metrics");
            assert_eq!(metrics.box_count, initial_metrics.expect("initial layout metrics").box_count);
            assert!(metrics.retained_box_count > 0, "{metrics:?}");
            assert!(metrics.pruned_source_count > 0, "{metrics:?}");
            assert!(metrics.reused_inline_contexts > 0, "{metrics:?}");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("only the changed SVG's result should be recomputed");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_svg_dom_metrics_and_paint_reuse_clean_nodes_and_definition_consumers() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/retained-svg-metrics.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 360, inner_height: 180, device_pixel_ratio: 1.0, ..Default::default()
        }))?;
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r##"
            document.body.style.cssText = "margin:0";
            document.body.innerHTML = `<div id="html">before</div>
                <svg width="0" height="0"><defs>
                  <linearGradient id="shared"><stop id="start" stop-color="red"/><stop id="end" offset="1" stop-color="red"/></linearGradient>
                </defs></svg>
                <svg id="a" width="100" height="45" style="position:absolute;left:0;top:40px">
                  <g style="transform:scale(2);transform-origin:center;transform-box:fill-box">
                    <path id="shape" d="M0 0H12V15H0Z"/>
                  </g>
                  <rect id="painted" x="30" y="0" width="60" height="15" fill="url(#shared)"/>
                  <text id="label" x="25" y="36" font-size="16">SVG</text>
                </svg>
                <svg id="b" width="100" height="40" style="position:absolute;left:120px;top:40px">
                  <rect id="second" width="90" height="30" fill="url(#shared)"/>
                </svg>
                <svg id="c" width="100" height="40" style="position:absolute;left:240px;top:40px">
                  <rect id="unrelated" width="30" height="30" fill="green"/>
                </svg>`;
            const byId = id => document.getElementById(id);
            const publish = () => ['shape', 'second', 'unrelated'].map(id => byId(id).getBoundingClientRect().width);
            const metrics = () => {
                const hasLength = byId('label').getComputedTextLength() > 0;
                return JSON.stringify([byId('shape').getBBox().width, byId('shape').getCTM().e, hasLength]);
            };
        "##)?;
        let queried = crate::layout_renderer::svg_dom_query_solve_count();
        assert_eq!(vm.eval("metrics()")?, "[12,-6,true]");
        assert_eq!(crate::layout_renderer::svg_dom_query_solve_count(), queried);
        assert_eq!(vm.eval("JSON.stringify(publish())")?, "[24,90,30]");
        let a = vm.retained_inline_svg_for_test("a").expect("first SVG result");
        let b = vm.retained_inline_svg_for_test("b").expect("second SVG result");
        let c = vm.retained_inline_svg_for_test("c").expect("third SVG result");
        let solves = crate::layout_renderer::svg_solve_count();
        assert_eq!(vm.eval("metrics()")?, "[12,-6,true]");
        assert_eq!(crate::layout_renderer::svg_dom_query_solve_count(), queried);

        vm.eval("byId('html').textContent = 'unrelated HTML change'; publish()")?;
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves);
        assert!(std::sync::Arc::ptr_eq(&a, &vm.retained_inline_svg_for_test("a").unwrap()));

        assert_eq!(vm.eval("byId('shape').setAttribute('d','M0 0H20V15H0Z'); metrics()")?, "[20,-10,true]");
        let updated = vm.retained_inline_svg_for_test("a").expect("updated result");
        assert_eq!(updated.reused_node_count, 2, "the gradient shape and shaped text");
        assert_eq!(crate::layout_renderer::svg_dom_query_solve_count(), queried);
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves + 1);
        assert!(std::sync::Arc::ptr_eq(&b, &vm.retained_inline_svg_for_test("b").unwrap()));

        assert_eq!(
            vm.eval("byId('start').setAttribute('stop-color','blue'); byId('end').setAttribute('stop-color','blue'); JSON.stringify(publish())")?,
            "[40,90,30]",
        );
        let a = vm.retained_inline_svg_for_test("a").expect("first consumer refreshed");
        assert!(!std::sync::Arc::ptr_eq(&a, &updated));
        assert_eq!(a.reused_node_count, 3, "the group, its shape, and the text");
        assert!(!std::sync::Arc::ptr_eq(&b, &vm.retained_inline_svg_for_test("b").unwrap()));
        assert!(std::sync::Arc::ptr_eq(&c, &vm.retained_inline_svg_for_test("c").unwrap()));
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves + 3);

        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(360, 180, 1.0))?.unwrap();
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for (x, expected) in [(50, [0, 0, 255, 255]), (140, [0, 0, 255, 255]), (250, [0, 128, 0, 255])] {
            let i = (47 * raster.width as usize + x) * 4;
            assert_eq!(raster.rgba[i..i+4], expected);
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG queries and paint consume the refreshed retained result");
}

#[tokio::test(flavor = "current_thread")]
async fn svg_text_length_uses_published_viewport_in_nested_iframes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-text-iframe-viewport.html")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Lazy);
        vm.eval(
            r##"
                document.body.style.margin = '0';
                const outer = document.createElement('iframe');
                outer.style.cssText = 'width: 200px; height: 100px; border: 0';
                document.body.append(outer);
                outer.contentDocument.body.style.margin = '0';
                outer.contentDocument.body.innerHTML = `
                    <div style="display: flex; width: 200px">
                        <div style="flex: 0 0 100px"></div>
                        <iframe style="width: 180px; min-width: 0; height: 80px; border: 0"></iframe>
                    </div>`;
                const inner = outer.contentDocument.querySelector('iframe');
                const doc = inner.contentDocument;
                doc.body.style.margin = '0';
                doc.head.innerHTML = `<style>
                    #responsive { font-size: 12px }
                    @media (min-width: 140px) {
                        #responsive { font-size: 24px }
                    }
                </style>`;
                doc.body.innerHTML = `<svg width="100" height="80" style="font-family: monospace">
                    <text id="wide" font-size="24" y="24">MMMM</text>
                    <text id="narrow" font-size="12" y="42">MMMM</text>
                    <text id="responsive" y="64">MMMM</text>
                </svg>`;
                const textMatches = expected => {
                    const length = id => doc.getElementById(id).getComputedTextLength();
                    return length('wide') > length('narrow') && length('narrow') > 0
                        && length('responsive') === length(expected);
                };
            "##,
        )?;
        assert_eq!(vm.eval("textMatches('wide')")?, "true", "authored width");

        vm.publish_layout_for_test()?;
        assert_eq!(
            vm.eval("JSON.stringify([inner.getBoundingClientRect().width, inner.contentWindow.innerWidth])")?,
            "[100,100]"
        );
        assert_eq!(vm.eval("textMatches('narrow')")?, "true", "used Flex size");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG text measurement uses the published iframe viewport");
}

#[tokio::test(flavor = "current_thread")]
async fn svg_length_queries_follow_the_used_css_and_nested_viewports() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/svg-length-viewports.html")?,
            );
            let vm = page.vm_mut();
            vm.set_layout_policy(policy);
            vm.eval(
                r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `<svg id="outer" width="50%" height="50%"
                    style="display:block;width:180px;height:80px">
                  <rect id="shape" width="50%" height="50%"/>
                  <svg id="nested" x="25%" width="50%" height="50%">
                    <rect id="nestedShape" width="50%" height="50%"/>
                  </svg>
                  <svg id="box" x="25%" width="50%" height="50%" viewBox="0 0 160 60">
                    <rect id="boxShape" width="50%" height="50%"/>
                  </svg>
                </svg>`;
                const [outer, shape, nested, nestedShape, box, boxShape] =
                    ['outer', 'shape', 'nested', 'nestedShape', 'box', 'boxShape']
                        .map(id => document.getElementById(id));
                const widths = () => JSON.stringify([
                    outer.width.baseVal.value, shape.width.baseVal.value,
                    nested.width.baseVal.value, nested.x.baseVal.value,
                    nestedShape.width.baseVal.value, box.width.baseVal.value,
                    boxShape.width.baseVal.value, shape.getBBox().width,
                ]);
                const publishedWidth = () => outer.getBoundingClientRect().width;
            "#,
            )?;
            assert_eq!(vm.eval("publishedWidth()")?, "180", "{policy:?}");
            assert_eq!(
                vm.eval("widths()")?,
                "[90,90,90,45,45,90,80,90]",
                "{policy:?}"
            );
            let measured = vm.layout_pass_observability_for_test().1;
            assert_eq!(
                vm.eval("widths()")?,
                "[90,90,90,45,45,90,80,90]",
                "{policy:?}"
            );
            assert_eq!(
                vm.layout_pass_observability_for_test().1,
                measured,
                "{policy:?}"
            );
            vm.eval("outer.style.width = '240px'")?;
            assert_eq!(
                vm.eval("widths()")?,
                "[120,120,120,60,60,120,80,120]",
                "{policy:?}"
            );
            let expected = if policy == LayoutPolicy::Lazy {
                "180"
            } else {
                "240"
            };
            assert_eq!(vm.eval("publishedWidth()")?, expected, "{policy:?}");
            assert_eq!(vm.eval("shape.remove(); shape.width.baseVal.value")?, "50");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG queries use live viewport sizes and retain the CSS snapshot policy");
}

#[tokio::test(flavor = "current_thread")]
async fn lazy_svg_viewport_queries_share_one_document_measurement() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/lazy-svg-viewports.html")?,
        );
        let vm = page.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Lazy);
        vm.eval(
            r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg id="a" width="120" height="40" style="display:block">
                <rect id="left" width="50%" height="10"/>
              </svg>
              <svg width="80" height="40" style="display:block;margin-left:12px">
                <rect id="right" width="50%" height="10"/>
                <foreignObject x="5" y="3" width="40" height="30">
                  <div id="host" style="padding-left:3px;padding-top:2px"></div>
                </foreignObject>
              </svg>
              <div id="slotted-host" style="margin-left:7px">
                <svg width="20" height="10" style="display:block;width:24px">
                  <rect id="slotted" width="50%" height="10"/>
                </svg>
              </div>`;
            const byId = id => document.getElementById(id);
            const shadow = byId('host').attachShadow({mode:'closed'});
            shadow.innerHTML = `<svg width="20" height="10" style="display:block">
                <rect id="inner" width="50%" height="10"/>
              </svg>`;
            const slottedShadow = byId('slotted-host').attachShadow({mode:'closed'});
            slottedShadow.innerHTML = `<svg width="200" height="100" viewBox="0 0 100 50" style="display:block">
                <foreignObject x="10" y="5" width="30" height="20">
                  <div style="padding-left:3px;padding-top:2px"><slot></slot></div>
                </foreignObject>
              </svg>`;
            const nodes = [byId('left'), byId('right'), shadow.getElementById('inner'), byId('slotted')];
            const query = () => JSON.stringify(nodes.map(node => {
                const matrix = node.getScreenCTM();
                return [node.width.baseVal.value, matrix.e, matrix.f];
            }));
        "#,
        )?;
        assert_eq!(vm.eval("byId('a').getBoundingClientRect().width")?, "120");
        let before = vm.layout_pass_observability_for_test().1;
        let initial = "[[60,0,0],[40,12,40],[10,20,45],[12,33,94]]";
        assert_eq!(vm.eval("query()")?, initial);
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        assert_eq!(
            vm.eval(
                "(() => { const result = query(); return Array.from({ length: 20 }, query).every(value => value === result) && result; })()"
            )?,
            initial
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);

        vm.eval("byId('a').style.width = '200px'")?;
        let before = vm.layout_pass_observability_for_test().1;
        let updated = "[[100,0,0],[40,12,40],[10,20,45],[12,33,94]]";
        assert_eq!(
            vm.eval("query()")?,
            updated
        );
        assert_eq!(vm.eval("query()")?, updated);
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        assert_eq!(vm.eval("byId('a').getBoundingClientRect().width")?, "120");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("all Lazy SVG viewport queries share the current Document measurement");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_coordinates_compose_through_foreign_object() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Realtime, LayoutPolicy::Lazy] {
            let mut page_vm = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/nested-svg-coordinates.html")?,
            );
            let vm = page_vm.vm_mut();
            vm.set_layout_policy(policy);
            vm.eval(
                r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `<svg style="display:block" width="200" height="100" viewBox="0 0 100 50">
                  <foreignObject x="10" y="5" width="30" height="20">
                    <div style="padding-left:3px;padding-top:2px">
                      <svg style="display:block" width="20" height="10" viewBox="0 0 10 5">
                        <rect id="nested" x="1" y="1" width="2" height="3"/>
                      </svg>
                    </div>
                  </foreignObject>
                </svg>`;
            "#,
            )?;
            let result = vm.eval(
                r#"
                const nested = document.querySelector('#nested');
                const matrix = m => m && [m.a,m.b,m.c,m.d,m.e,m.f];
                const screen = matrix(nested.getScreenCTM());
                const local = matrix(nested.getCTM());
                const {x,y,width,height} = nested.getBoundingClientRect();
                JSON.stringify([screen, local, [x,y,width,height]])
            "#,
            )?;
            assert_eq!(
                result, "[[4,0,0,4,26,14],[2,0,0,2,0,0],[30,18,8,12]]",
                "{policy:?}"
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG coordinates compose the enclosing CSS and SVG viewports");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_foreign_object_reuses_clean_css_layout_after_mutation() {
    run_page_vm_async_test(async move {
        use crate::layout_renderer::reused_foreign_object_css_sources;

        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/retained-foreign-object.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg width="120" height="80" style="display:block">
                <foreignObject id="foreign" x="10" y="5" width="100" height="70">
                  <div><div id="dirty" style="width:30px;height:20px;background:red"></div></div>
                  <section><div id="clean" style="width:45px;height:15px;background:blue"></div></section>
                </foreignObject>
              </svg>`;
            const get = id => document.getElementById(id);
            const measure = () => JSON.stringify(['dirty', 'clean'].map(id => get(id).getBoundingClientRect().width));
        "#)?;
        assert_eq!(vm.eval("measure()")?, "[30,45]");
        let before = reused_foreign_object_css_sources();
        assert_eq!(vm.eval("get('dirty').style.width = '60px'; measure()")?, "[60,45]");
        assert!(reused_foreign_object_css_sources() > before, "clean CSS boxes should be reused");

        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(120, 80, 1.0))?.unwrap();
        let paint = moli_paint::raster_snapshot(&snapshot)?;
        for (x, y, color) in [(65usize, 12, [255, 0, 0, 255]), (40, 30, [0, 0, 255, 255])] {
            let pixel = (y * paint.width as usize + x) * 4;
            assert_eq!(paint.rgba[pixel..pixel+4], color);
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("foreignObject keeps CSS layout under the owning SVG");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_foreign_object_contents_reparenting_matches_fresh_layout() {
    run_page_vm_async_test(async move {
        use crate::layout_renderer::reused_foreign_object_css_sources;

        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/foreign-object-contents.html")?,
        );
        let viewport = moli_layout::PaintViewport::new(180, 110, 1.0);
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: viewport.css_width,
            inner_height: viewport.css_height,
            device_pixel_ratio: f64::from(viewport.device_pixel_ratio),
            ..Default::default()
        }))?;
        let vm = page.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg width="180" height="110" style="display:block">
              <foreignObject x="10" y="5" width="160" height="90">
                <div>
                  <div id="small" style="display:contents;font:10px/1 monospace;color:red">
                    <div id="moved"><span style="display:contents"><span id="leaf"
                        style="display:block;width:4em;height:1em;background:currentColor">text</span></span></div>
                  </div>
                  <div style="height:5px"></div>
                  <div id="large" style="display:contents;font:20px/1 monospace;color:blue"></div>
                  <div id="stable" style="width:14px;height:7px;background:green"></div>
                </div>
              </foreignObject>
            </svg>`;
            const [small, large, moved, leaf, stable] = ['small', 'large', 'moved', 'leaf', 'stable']
                .map(id => document.getElementById(id));
            const measure = () => {
                const {y, width, height} = leaf.getBoundingClientRect();
                return JSON.stringify([small.getClientRects().length, large.getClientRects().length,
                    y, width, height, stable.getBoundingClientRect().top]);
            };
        "#)?;
        assert_eq!(vm.eval("measure()")?, "[0,0,5,40,10,20]");
        let reuse_before = reused_foreign_object_css_sources();
        let retained_geometry = vm.eval("large.append(moved); measure()")?;
        assert_eq!(retained_geometry, "[0,0,10,80,20,30]");
        assert!(reused_foreign_object_css_sources() > reuse_before);
        let retained = vm.screenshot_layout_snapshot(viewport)?.unwrap();

        let host = vm.context_host_weak_for_test().upgrade().unwrap();
        host.borrow().reset_document_layout_state();
        let fresh = vm.screenshot_layout_snapshot(viewport)?.unwrap();
        assert_eq!(vm.eval("measure()")?, retained_geometry);

        let retained = moli_paint::raster_snapshot(&retained)?;
        let fresh = moli_paint::raster_snapshot(&fresh)?;
        assert!(retained.rgba == fresh.rgba, "retained pixels differ from fresh layout");
        let pixel = ((25 * retained.width + 75) * 4) as usize;
        assert_eq!(retained.rgba[pixel..pixel + 4], [0, 0, 255, 255]);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("a subtree moved between transparent wrappers uses the new inherited style");
}

#[tokio::test(flavor = "current_thread")]
async fn foreign_object_cssom_and_programmatic_scroll_use_the_embedded_boxes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Realtime, LayoutPolicy::Lazy] {
            let mut page = test_page_vm_with_loader_and_document_url(
                &loader, Vec::new(), Url::parse("https://example.com/foreign-object-scroll.html")?,
            );
            page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: 120, inner_height: 100, device_pixel_ratio: 1.0, ..Default::default()
            }))?;
            let vm = page.vm_mut();
            vm.set_layout_policy(policy);
            vm.eval(r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `<svg width="120" height="100" style="display:block">
                  <foreignObject id="foreign" x="10" y="10" width="100" height="90">
                    <div id="scroller" style="width:80px;height:40px;overflow:hidden">
                      <div id="first" style="height:20px;background:red"></div>
                      <div id="rest" style="height:80px;background:blue;position:relative">
                        <div id="end" style="position:absolute;top:66px;width:4px;height:10px"></div>
                      </div>
                    </div>
                    <div id="scaled" style="width:20px;height:8px;padding:2px;border:1px solid;transform:scaleX(2)"></div>
                  </foreignObject>
                </svg>`;
                const byId = id => document.getElementById(id);
                const [scroller, rest, scaled] = ['scroller', 'rest', 'scaled'].map(byId);
                const hit = () => document.elementFromPoint(15, 15)?.id;
            "#)?;
            assert_eq!(vm.eval(r#"JSON.stringify([scroller.offsetWidth, scroller.clientWidth,
                scroller.scrollHeight, scroller.getBoundingClientRect().width, scroller.offsetParent?.id,
                scaled.offsetWidth, scaled.clientWidth, scaled.clientLeft, scaled.getBoundingClientRect().width])"#)?,
                r#"[80,80,100,80,"foreign",26,24,1,52]"#, "{policy:?}");
            assert_eq!(vm.eval("hit()")?, "first");
            assert_eq!(vm.eval("scroller.scrollTo(0, 5); scroller.scrollBy(0, 5); scroller.scrollTop")?, "10");
            assert_eq!(vm.eval("scroller.scrollTop = 500; scroller.scrollTop")?, "60");
            assert_eq!(vm.eval("byId('end').scrollIntoView({block:'end'}); scroller.scrollTop")?, "56");
            assert_eq!(vm.eval("scroller.scrollTop = 20; scroller.scrollTop")?, "20");
            if policy == LayoutPolicy::Realtime {
                assert_eq!(vm.eval("JSON.stringify([rest.getBoundingClientRect().y, hit()])")?, r#"[10,"rest"]"#);
            }
            let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(120, 100, 1.0))?.unwrap();
            let raster = moli_paint::raster_snapshot(&snapshot)?;
            let pixel = ((15 * raster.width) as usize + 15) * 4;
            assert_eq!(raster.rgba[pixel..pixel+4], [0, 0, 255, 255], "{policy:?}");
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("the embedded HTML box supplies dimensions, scrolling, and paint");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_hits_follow_positioned_cells_and_span_pointer_events() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-cell-hits.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r#"
            document.body.style.cssText = "margin:0";
            document.body.innerHTML = `<svg id="root" width="200" height="145">
                <text id="letters" x="10 120" y="40" font-family="Arial" font-size="28">AB</text>
                <text id="spans" y="82" font-family="Arial" font-size="28">
                  <tspan id="one" x="10">A</tspan><tspan id="two" x="120" rotate="30">B</tspan>
                </text>
                <text id="blocked" x="10" y="122" font-family="Arial" font-size="28"><tspan pointer-events="none">A</tspan></text>
            </svg>`;
        "#)?;
        assert_eq!(vm.eval(r#"JSON.stringify([[14,30],[80,30],[128,30],[14,73],[80,74],
            [124,74],[138,85],[14,113]].map(([x,y])=>document.elementFromPoint(x,y)?.id))"#)?,
            r#"["letters","root","letters","one","root","root","two","root"]"#);
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG text cells provide event targets");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn realtime_svg_definition_removal_and_scope_move_refresh_retained_paint() {
    run_page_vm_async_test(async move {
        use moli_layout::{LayoutFlushReason, PaintCaptureRequest, PaintViewport};

        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-definition-removal.html")?,
        );
        let viewport = PaintViewport::new(144, 32, 1.0);
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: viewport.css_width,
            inner_height: viewport.css_height,
            device_pixel_ratio: f64::from(viewport.device_pixel_ratio),
            ..Default::default()
        }))?;
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        vm.eval(r##"
            document.body.style.cssText = "margin:0";
            document.body.innerHTML = `
                <svg width="0" height="0"><defs id="earlier"></defs></svg>
                <svg id="resources" width="0" height="0"><defs id="defs">
                    <linearGradient id="gradient"><stop stop-color="red"/><stop offset="1" stop-color="red"/></linearGradient>
                </defs></svg>
                <svg id="consumer" width="32" height="24" style="position:absolute;left:0;top:0">
                    <rect width="32" height="24" fill="url(#gradient) blue"/>
                </svg>
                <svg width="32" height="24" style="position:absolute;left:36px;top:0">
                    <foreignObject width="32" height="24" overflow="hidden">
                        <div style="width:100%;height:100%;display:flex">
                            <svg viewBox="0 0 32 24" preserveAspectRatio="none" style="flex:none;display:block;width:100%;height:100%">
                                <rect id="nested-shape" width="32" height="24" fill="url(#gradient) blue"/>
                            </svg>
                        </div>
                    </foreignObject>
                </svg>
                <svg id="unrelated" width="32" height="24" style="position:absolute;left:72px;top:0">
                    <rect width="32" height="24" fill="lime"/>
                </svg>
                <svg width="32" height="24" style="position:absolute;left:108px;top:0">
                    <defs><pattern id="tile" width="16" height="24" patternUnits="userSpaceOnUse">
                        <rect width="16" height="24" fill="url(#gradient) blue"/>
                    </pattern></defs>
                    <g><rect width="16" height="24" fill="url(#tile)"/></g>
                    <g transform="translate(16 0)"><rect width="16" height="24" fill="url(#tile)"/></g>
                </svg>
                <p id="note">before</p>
                <div id="shadow-host"></div>`;
            const byId = id => document.getElementById(id);
            const gradient = byId('gradient');
            const definitions = byId('defs');
            const duplicate = () => byId('earlier').innerHTML =
                '<linearGradient id="gradient"><stop stop-color="blue"/><stop offset="1" stop-color="blue"/></linearGradient>';
            const shadow = byId('shadow-host').attachShadow({mode: 'open'});
            shadow.innerHTML = '<svg width="0" height="0"><defs></defs></svg>';
        "##)?;
        let session = crate::runtime::RendererScreencastPaintSession::default();
        let capture = |vm: &mut crate::script_vm::ScriptVm| -> anyhow::Result<_> {
            let snapshot = vm.paint_current_screen_layout(
                Some(&session),
                viewport,
                PaintCaptureRequest::viewport(),
                LayoutFlushReason::Screencast,
            )?.expect("retained screen capture");
            let image = moli_paint::raster_snapshot(&snapshot)?;
            let row = 8 * image.width as usize;
            let pixels = image.rgba.as_chunks::<4>().0;
            assert_eq!(pixels[row + 76], [0, 255, 0, 255]);
            // Both branches need the gradient dependency, including the one
            // that reused the first branch's projected pattern tile.
            Ok([8, 44, 116, 132].map(|x| pixels[row + x]))
        };
        const RED: [u8; 4] = [255, 0, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        assert_eq!(capture(vm)?, [RED; 4]);
        assert_eq!(vm.eval("byId('nested-shape').getBoundingClientRect().width")?, "32");
        let unrelated = vm.retained_inline_svg_for_test("unrelated").expect("unrelated SVG");
        for (mutation, expected) in [
            ("duplicate()", BLUE),
            ("byId('earlier').textContent = ''", RED),
            ("gradient.remove()", BLUE),
            ("definitions.append(gradient)", RED),
            ("definitions.remove()", BLUE),
            ("byId('resources').append(definitions)", RED),
        ] {
            vm.eval(mutation)?;
            assert_eq!(capture(vm)?, [expected; 4], "{mutation}");
            let current = vm.retained_inline_svg_for_test("unrelated").unwrap();
            assert!(std::sync::Arc::ptr_eq(&unrelated, &current), "{mutation}");
        }
        vm.eval("shadow.querySelector('defs').append(gradient)")?;
        assert_eq!(capture(vm)?, [BLUE; 4]);
        let missing = vm.retained_inline_svg_for_test("consumer").expect("SVG with a missing ID");
        vm.eval("byId('note').textContent = 'unrelated HTML change'")?;
        assert_eq!(capture(vm)?, [BLUE; 4]);
        assert!(std::sync::Arc::ptr_eq(&missing, &vm.retained_inline_svg_for_test("consumer").unwrap()));
        Ok::<_, anyhow::Error>(())
    }).await.expect("retained SVG paint follows definitions leaving the reference scope");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_pattern_tiles_keep_the_definition_style_and_origin() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-pattern.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="40" height="24" style="display:block;color:blue">
                <defs color="red">
                    <pattern id="tile" patternUnits="userSpaceOnUse" x="2" width="8" height="8" viewBox="0 0 8 8">
                        <rect width="4" height="8" fill="currentColor"/>
                    </pattern>
                </defs>
                <rect x="3" y="2" width="30" height="18" fill="url(#tile)"/>
            </svg>`;
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(40, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| {
            let at = (10 * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(2), [255, 255, 255, 255]);
        assert_eq!(pixel(5), [255, 0, 0, 255]);
        assert_eq!(pixel(8), [255, 255, 255, 255]);
        assert_eq!(pixel(11), [255, 0, 0, 255]);
        assert_eq!(pixel(17), [255, 255, 255, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG patterns should tile the styled native resource scene");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_applies_opacity_to_a_composited_group_and_shape() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-opacity.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="70" height="24" style="display:block">
              <g opacity=".5"><rect x="2" y="2" width="20" height="18" fill="red"/>
                 <rect x="12" y="2" width="20" height="18" fill="red"/></g>
              <rect x="42" y="4" width="20" height="14" fill="red" stroke="red" stroke-width="4" opacity=".5"/>
            </svg>`;
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(70, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| {
            let at = (10 * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        let single = pixel(5);
        assert_eq!(single, pixel(15));
        assert_eq!(single, pixel(43));
        assert_eq!(single, pixel(50));
        assert!((126..=129).contains(&single[1]));
        assert_eq!(single, [255, single[1], single[1], 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG group painting should apply joint opacity to overlapping ink");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_combines_clip_children_without_filling_even_odd_holes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-clip-union.html")?,
        );
        page_vm.vm_mut().eval(
            r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="48" height="28" style="display:block">
              <defs><clipPath id="window">
                <path d="M3 3H23V23H3Z M7 7H19V19H7Z" clip-rule="evenodd"/>
                <rect x="14" y="10" width="17" height="9"/>
              </clipPath></defs>
              <rect x="1" y="1" width="40" height="25" fill="red" clip-path="url(#window)"/>
            </svg>`;
        "##,
        )?;

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(48, 28, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(5, 6), [255, 0, 0, 255]);
        assert_eq!(pixel(10, 12), [255, 255, 255, 255]);
        assert_eq!(pixel(16, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(27, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(34, 12), [255, 255, 255, 255]);

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG clip children should form the union of their own filled silhouettes");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_applies_native_shape_clip_and_gradient_stroke() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-clip.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="60" height="24">' +
                '<defs><clipPath id="window" clipPathUnits="objectBoundingBox">' +
                '<rect x="0.25" width="0.5" height="1"/></clipPath>' +
                '<linearGradient id="paint" gradientUnits="userSpaceOnUse" x1="30" x2="56">' +
                '<stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>' +
                '<rect id="target" x="4" y="4" width="20" height="12" fill="red" clip-path="url(#window)"/>' +
                '<path id="line" d="M30 10H56" fill="none" stroke="url(#paint)" stroke-width="4"/>' +
                '</svg>';
        "##)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let at = (y * raster.width as usize + x) * 4;
            &raster.rgba[at..at + 4]
        };
        assert_eq!(pixel(5, 10), [255, 255, 255, 255]);
        assert_eq!(pixel(14, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(22, 10), [255, 255, 255, 255]);
        assert!(pixel(32, 10)[0] > pixel(32, 10)[2]);
        assert!(pixel(53, 10)[0] < pixel(53, 10)[2]);
        assert_eq!(pixel(40, 13), [255, 255, 255, 255]);
        assert_eq!(page_vm.vm_mut().eval(r#"
            JSON.stringify([document.getElementById('target').getBBox().width,
                document.getElementById('line').isPointInStroke({x:40,y:11}),
                document.getElementById('line').isPointInStroke({x:40,y:13})]);
        "#)?, "[20,true,false]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG clips and stroke outlines use native geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_non_scaling_stroke_uses_the_root_viewport_for_paint_and_hits() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-vector-effect.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="40" height="40" viewBox="0 0 20 20"
                style="display:block;position:absolute;left:0;top:0;transform-origin:0 0;transform:scale(2)">
                <path id="line" d="M1 5H19" stroke="red" stroke-width="2" vector-effect="non-scaling-stroke"/>
            </svg>
            <svg width="40" height="40" viewBox="0 0 20 20" style="display:block;position:absolute;left:100px;top:0">
                <path d="M1 5H19" stroke="blue" stroke-width="2" vector-effect="non-scaling-stroke"/>
            </svg>`;
        "##)?;

        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 90, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let scan = |x: usize, color: [u8; 4]| {
            (0..40).filter(|&y| {
                let at = (y * raster.width as usize + x) * 4;
                raster.rgba[at..at + 4] == color
            }).collect::<Vec<_>>()
        };
        assert_eq!(scan(20, [255, 0, 0, 255]), vec![18, 19, 20, 21]);
        assert_eq!(scan(120, [0, 0, 255, 255]), vec![9, 10]);
        assert_eq!(vm.eval(r#"const line = document.getElementById('line'); JSON.stringify([5.4,5.6].map(y => line.isPointInStroke(new DOMPoint(5,y))))"#)?,
            "[true,false]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("non-scaling strokes should share the outer SVG viewport transform");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_patterns_inherit_tiles_and_follow_the_fill_and_stroke_paths() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-pattern-tiling.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="80" height="36" style="display:block">
                <defs>
                    <pattern id="base" width="8" height="8" patternUnits="userSpaceOnUse">
                        <rect width="4" height="8" fill="red"/>
                        <rect x="4" width="4" height="8" fill="blue"/>
                    </pattern>
                    <pattern id="tile" href="#base" x="2"/>
                </defs>
                <path d="M0 0 H32 V32 H0 Z M8 8 H24 V24 H8 Z" fill="url(#tile)" fill-rule="evenodd"/>
                <rect x="42" y="8" width="24" height="16" fill="none" stroke="url(#tile)" stroke-width="6"/>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(80, 36, 1.0))?
            .expect("SVG pattern screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(3, 3), [255, 0, 0, 255]);
        assert_eq!(pixel(7, 3), [0, 0, 255, 255]);
        assert_eq!(pixel(11, 11), [255, 255, 255, 255]);
        assert_eq!(pixel(43, 7), [255, 0, 0, 255]);
        assert_eq!(pixel(47, 7), [0, 0, 255, 255]);
        assert_eq!(pixel(51, 15), [255, 255, 255, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("pattern templates should paint the fill and stroked outline");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_path_shares_glyph_placement_and_dom_geometry() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-text-path.html")?,
        );
        let vm = page_vm.vm_mut();
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns the font services");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="110" height="50" style="display:block">
                <defs><path id="horizontal" d="M20 18 H80"/>
                      <path id="vertical" d="M85 2 V42"/></defs>
                <text id="row" x="12" y="7" dx="1" dy="2" font-family="Ahem" font-size="10" fill="red"><textPath id="along" href="#horizontal" startOffset="8">XX</textPath></text>
                <text font-family="Ahem" font-size="10" fill="blue"><textPath href="#vertical" startOffset="25%">XX</textPath></text>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(110, 50, 1.0))?
            .expect("SVG text path requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(37, 16), [255, 255, 255, 255]);
        assert_eq!(pixel(43, 16), [255, 0, 0, 255]);
        assert_eq!(pixel(54, 16), [255, 0, 0, 255]);
        assert_eq!(pixel(89, 15), [0, 0, 255, 255]);
        assert_eq!(pixel(78, 20), [255, 255, 255, 255]);
        assert_eq!(vm.eval(r#"
            const out = id => {
                const node = document.getElementById(id), b = node.getBBox();
                return [b.x,b.y,b.width,b.height,node.getComputedTextLength()];
            };
            JSON.stringify([out('row'),out('along')]);
        "#)?, "[[41,12,20,10,20],[41,12,20,10,20]]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("glyphs follow the path while the same positions answer SVG DOM queries");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_markers_use_vertex_tangents_and_the_consumer_stroke() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-markers.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="55" height="42" style="display:block">
                <defs><marker id="tip" markerWidth="6" markerHeight="6" viewBox="0 0 6 6"
                    refX="3" refY="3" orient="auto-start-reverse">
                    <rect x="3" y="2" width="3" height="2" fill="context-stroke"/>
                </marker></defs>
                <path id="target" d="M14 13 H36 V32" fill="none" stroke="red"
                      marker-start="url(#tip)" marker-mid="url(#tip)" marker-end="url(#tip)"/>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(55, 42, 1.0))?
            .expect("SVG vertex marker requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(12, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(37, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(35, 33), [255, 0, 0, 255]);
        assert_eq!(pixel(12, 16), [255, 255, 255, 255]);
        assert_eq!(vm.eval(r#"JSON.stringify((b=>[b.x,b.y,b.width,b.height])(document.getElementById('target').getBBox()))"#)?, "[14,13,22,19]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("vertex markers paint from path geometry without changing its object bounds");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_filter_primitives_and_css_functions_keep_their_order() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-filter-order.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(
            r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="75" height="25" style="display:block">
                <defs><filter id="filter" x="-1" y="-1" width="3" height="3"
                    color-interpolation-filters="sRGB">
                    <feColorMatrix type="saturate" values="0" result="gray"/>
                    <feDropShadow in="gray" dx="8" dy="0" stdDeviation="0" flood-color="lime"/>
                </filter></defs>
                <rect x="5" y="5" width="10" height="12" fill="red" filter="url(#filter)"/>
                <g style="filter:grayscale(1) drop-shadow(8px 0 lime)">
                    <rect x="42" y="5" width="10" height="12" fill="red"/>
                </g>
            </svg>`;
        "##,
        )?;

        let screenshot = vm
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(75, 25, 1.0))?
            .expect("SVG filter screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(9, 8), pixel(46, 8));
        let gray = pixel(9, 8)[0];
        assert!((52..=56).contains(&gray));
        assert_eq!(pixel(9, 8), [gray, gray, gray, 255]);
        assert_eq!(pixel(19, 8), [0, 255, 0, 255]);
        assert_eq!(pixel(56, 8), [0, 255, 0, 255]);

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("all sources use ordered native filter operations");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_resolves_position_lists_per_character() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-text-lists.html")?,
        );
        let vm = page_vm.vm_mut();
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns font service");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="60" height="32" style="display:block" font-family="Ahem" font-size="10">
                <text id="letters" x="4 25 46" y="12 24 16" fill="red">XXX</text>
            </svg>`;
        "##)?;
        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 32, 1.0))?
            .expect("positioned SVG text requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(6, 8), [255, 0, 0, 255]);
        assert_eq!(pixel(27, 20), [255, 0, 0, 255]);
        assert_eq!(pixel(48, 12), [255, 0, 0, 255]);
        assert_eq!(pixel(18, 12), [255, 255, 255, 255]);
        assert_eq!(vm.eval(r#"
            const text = document.getElementById('letters'), b = text.getBBox();
            JSON.stringify([b.x,b.y,b.width,b.height,text.getComputedTextLength()]);
        "#)?, "[4,4,52,22,30]");
        Ok::<_, anyhow::Error>(())
    }).await.expect("per-character coordinates must come from the same layout in paint and geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_aligns_whitespace_spacing_and_rotated_glyphs() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-text-compat.html")?,
        );
        let vm = page_vm.vm_mut();
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns font services");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        assert_eq!(vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="160" height="118" style="display:block" font-family="Ahem" font-size="10">
                <text x="5" y="17" style="white-space:pre"><tspan id="before">X</tspan>
<tspan id="after">X</tspan></text>
                <text x="4" y="37">X<tspan id="spaced" textLength="26">XX</tspan><tspan id="following">X</tspan></text>
                <text x="24" y="66" textLength="20" lengthAdjust="spacingAndGlyphs" rotate="30" fill="red">X</text>
                <g transform="translate(104 0) scale(2 1) translate(-104 0)">
                    <text x="104" y="66" rotate="30" fill="red">X</text>
                </g>
                <text x="4" y="95" textLength="104">X<tspan textLength="26"><tspan id="nestedFirst">X</tspan><tspan id="nestedLast">X</tspan></tspan><tspan id="nestedFollowing">X</tspan></text>
                <text x="4" y="113" textLength="104" lengthAdjust="spacingAndGlyphs">X<tspan textLength="26"><tspan id="nestedStretched">X</tspan>X</tspan><tspan id="stretchedFollowing">X</tspan></text>
            </svg>`;
            const box = id => document.getElementById(id).getBBox();
            JSON.stringify([box('before').y === box('after').y, box('after').x - box('before').x,
                box('spaced').width, box('following').x,
                box('nestedFirst').x, box('nestedLast').x, box('nestedFollowing').x,
                box('nestedStretched').x, box('nestedStretched').width, box('stretchedFollowing').width]);
        "##)?, "[true,20,26,46,40,82,98,24,10,20]");

        let snapshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 118, 1.0))?
            .expect("SVG text must be painted");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let (pixels, _) = raster.rgba.as_chunks::<4>();
        let (rows, _) = pixels.as_chunks::<160>();
        let mut red_pixels = 0;
        for row in &rows[46..82] {
            let (left, right) = row.split_at(80);
            for (a, b) in left.iter().zip(right) {
                assert!(a.iter().zip(b).all(|(&x, &y)| x.abs_diff(y) <= 2), "{a:?} vs {b:?}");
                red_pixels += usize::from(*a == [255, 0, 0, 255]);
            }
        }
        assert!(red_pixels > 60);
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG text bounds and ink should follow the resolved positions");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_dom_geometry_uses_instances_and_shaped_text() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-queries.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 170, inner_height: 130, device_pixel_ratio: 1.0, ..Default::default()
        }))?;
        let vm = page_vm.vm_mut();
        vm.set_layout_policy(LayoutPolicy::Realtime);
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns font services");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        assert_eq!(vm.eval(r##"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg width="160" height="120" font-family="Ahem" font-size="10">
                <defs><rect id="scaled" width="12" height="8" transform="translate(30 20) scale(2)"/></defs>
                <use id="instance" x="10" y="10" href="#scaled"/>
                <use id="fill-instance" x="30" y="12" href="#scaled"
                    style="transform-box:fill-box;transform-origin:center;transform:scale(2)"/>
                <g id="cycle"><rect width="20" height="8"/><use id="invalid" href="#cycle"/></g>
                <g style="transform-box:fill-box;transform-origin:center;transform:scale(2)">
                    <rect id="shape" x="40" y="60" width="10" height="10"/>
                </g>
                <text x="5" y="90"><a><tspan id="linked">XX</tspan></a></text>
                <text x="5" y="110"><textPath id="missing" href="#absent">XX</textPath></text>
            </svg>`;
            const byId = id => document.getElementById(id);
            const rect = r => [r.x, r.y, r.width, r.height];
            const instance = byId('instance');
            const m = byId('shape').getCTM();
            const fillInstance = byId('fill-instance');
            const useMatrix = fillInstance.getCTM();
            const text = id => {
                const node = byId(id);
                return [node.getBBox().width, node.getComputedTextLength(), node.getNumberOfChars()];
            };
            JSON.stringify([rect(instance.getBBox()), rect(instance.getBoundingClientRect()),
                rect(fillInstance.getBoundingClientRect()), [useMatrix.a,useMatrix.e,useMatrix.f],
                byId('invalid').getBBox().width,
                [m.a, m.e, m.f], text('linked'), text('missing')]);
        "##)?, "[[40,30,24,16],[40,30,24,16],[78,36,48,32],[2,-42,-28],0,[2,-45,-65],[20,20,2],[20,20,2]]");
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG geometry should use the current instance and text layout");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_length_rotation_and_stroke_share_shaped_glyphs() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-text-positioning.html")?,
        );
        let vm = page_vm.vm_mut();
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns font service");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="120" height="50" style="display:block" font-family="Ahem" font-size="10">
                <text id="stretch" x="10" y="18" textLength="30" lengthAdjust="spacingAndGlyphs" fill="red">XX</text>
                <text id="spacing" x="10" y="38" textLength="30" fill="red">XX</text>
                <text id="rotate" x="60" y="18" rotate="90" fill="blue">X</text>
                <text id="stroke" x="90" y="18" fill="none" stroke="lime" stroke-width="2">X</text>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(120, 50, 1.0))?
            .expect("SVG text positioning requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(17, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(22, 14), [255, 255, 255, 255]);
        assert_eq!(pixel(28, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(25, 34), [255, 255, 255, 255]);
        assert_eq!(pixel(32, 34), [255, 0, 0, 255]);
        assert_eq!(pixel(64, 21), [0, 0, 255, 255]);
        assert_eq!(pixel(89, 14), [0, 255, 0, 255]);
        assert_eq!(pixel(92, 14), [255, 255, 255, 255]);
        assert_eq!(vm.eval(r#"
            const out = id => {
                const node = document.getElementById(id), b = node.getBBox();
                return [b.x,b.y,b.width,b.height,node.getComputedTextLength()];
            };
            JSON.stringify(['stretch','spacing','rotate','stroke'].map(out));
        "#)?, "[[10,10,30,10,30],[10,30,30,10,20],[58,18,10,10,10],[90,10,10,10,10]]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("text positioning should be visible in both shaped paint and DOM measurements");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_root_clip_use_and_filter_offset_project_in_viewport_space() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-root-effects.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white;display:flex';
            document.body.innerHTML = `<svg width="50" height="36" viewBox="0 0 25 18" clip-path="url(#cut)">
                <defs><rect id="strip" width="6" height="16"/>
                      <clipPath id="cut"><use href="#strip" x="5"/></clipPath></defs>
                <rect width="25" height="18" fill="red"/>
            </svg>
            <svg width="50" height="36" filter="url(#offset)">
                <defs><filter id="offset" x="0" y="0" width="50" height="36" filterUnits="userSpaceOnUse">
                    <feOffset dx="15" dy="3"/>
                </filter></defs>
                <rect x="4" y="3" width="10" height="10" fill="blue"/>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 36, 1.0))?
            .expect("SVG viewport effects request paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(5, 10), [255, 255, 255, 255]);
        assert_eq!(pixel(15, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(26, 10), [255, 255, 255, 255]);
        assert_eq!(pixel(55, 10), [255, 255, 255, 255]);
        assert_eq!(pixel(72, 10), [0, 0, 255, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("native root effects use the same projected viewport as their children");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_root_mask_applies_to_the_css_background_and_svg_content() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-root-mask.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(
            r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="40" height="20"
                    style="display:block;background:red;mask:url(#half)">
                <defs><mask id="half" maskUnits="userSpaceOnUse" x="0" y="0" width="40" height="20">
                    <rect width="20" height="20" fill="white"/>
                </mask></defs>
                <rect x="10" width="30" height="20" fill="blue"/>
            </svg>`;
        "##,
        )?;

        let screenshot = vm
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(40, 20, 1.0))?
            .expect("SVG viewport mask requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(5, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(15, 10), [0, 0, 255, 255]);
        assert_eq!(pixel(25, 10), [255, 255, 255, 255]);

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("the inline SVG's mask source belongs to the outer CSS box group");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_text_can_supply_shape_coverage_for_paint_and_clips() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-text-coverage.html")?,
        );
        let vm = page_vm.vm_mut();
        let host = vm.context_host_weak_for_test().upgrade().expect("page owns font service");
        host.borrow().register_layout_test_font("Ahem", include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf",
        )).to_vec());
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="60" height="46" style="display:block" font-family="Ahem" font-size="10">
                <defs>
                    <linearGradient id="glyphs">
                        <stop offset="0" stop-color="red"/><stop offset=".5" stop-color="red"/>
                        <stop offset=".5" stop-color="blue"/><stop offset="1" stop-color="blue"/>
                    </linearGradient>
                    <clipPath id="words"><text x="10" y="38" fill="none">XX</text></clipPath>
                </defs>
                <text x="10" y="18" fill="url(#glyphs)">XX</text>
                <rect width="50" y="24" height="20" fill="lime" clip-path="url(#words)"/>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 46, 1.0))?
            .expect("SVG glyph masks request paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(13, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(18, 14), [255, 255, 255, 255]);
        assert_eq!(pixel(23, 14), [0, 0, 255, 255]);
        assert_eq!(pixel(13, 34), [0, 255, 0, 255]);
        assert_eq!(pixel(18, 34), [255, 255, 255, 255]);
        assert_eq!(pixel(23, 34), [0, 255, 0, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("text provides glyph coverage for both gradient fill and clip paths");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_blends_shapes_and_selects_one_switch_branch() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-blending.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="64" height="36" style="display:block">
                <switch>
                    <rect systemLanguage="zh" width="20" height="20" fill="lime"/>
                    <rect systemLanguage="en" width="20" height="20" fill="red"/>
                    <rect width="20" height="20" fill="blue"/>
                </switch>
                <g style="mix-blend-mode:multiply"><rect x="12" y="5" width="20" height="12" fill="blue"/></g>
                <rect x="40.4" y="5.4" width="12.4" height="12.5" fill="red" shape-rendering="crispEdges"/>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(64, 36, 1.0))?
            .expect("SVG blend and switch request paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(5, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(15, 10), [0, 0, 0, 255]);
        assert_eq!(pixel(25, 10), [0, 0, 255, 255]);
        assert_eq!(pixel(40, 5), [255, 0, 0, 255]);
        assert_eq!(pixel(52, 17), [255, 0, 0, 255]);
        assert_eq!(pixel(53, 17), [255, 255, 255, 255]);

        Ok::<_, anyhow::Error>(())
    }).await.expect("switch selection, device-snapped rectangle paint, and blending use the native scene");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_empty_nodes_and_missing_effects_keep_other_graphics() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-empty-nodes.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="60" height="20" style="display:block" clip-path="url(#missing-clip)">
                <rect width="20" height="20" fill="red"/>
                <text x="20" y="10"></text>
                <rect id="middle" x="20" width="20" height="20" fill="lime" filter="url(#missing-filter)"/>
                <rect x="40" width="20" height="20" fill="blue"/>
            </svg>`;
        "##)?;
        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 20, 1.0))?
            .expect("SVG viewport requests paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(10, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(30, 10), [0, 255, 0, 255]);
        assert_eq!(pixel(50, 10), [0, 0, 255, 255]);
        assert_eq!(vm.eval(r#"String(document.getElementById('middle').getBoundingClientRect().width)"#)?, "20");
        Ok::<_, anyhow::Error>(())
    }).await.expect("empty nodes and missing local references must leave their neighboring graphics intact");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_group_effects_use_the_group_bounds() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-group-effects.html")?,
        );
        let vm = page_vm.vm_mut();
        vm.eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="120" height="46" style="display:block">
                <defs>
                    <clipPath id="half" clipPathUnits="objectBoundingBox">
                        <rect width=".5" height="1"/>
                    </clipPath>
                    <mask id="band" maskContentUnits="objectBoundingBox" style="mask-type:alpha">
                        <rect width="1" height=".5" fill="white"/>
                    </mask>
                    <filter id="shadow" x="-1" y="-1" width="3" height="3">
                        <feDropShadow dx="8" dy="0" stdDeviation="0" flood-color="lime"/>
                    </filter>
                </defs>
                <g id="group" transform="translate(10 5)" clip-path="url(#half)" mask="url(#band)">
                    <rect x="10" y="5" width="10" height="20" fill="red"/>
                    <rect x="20" y="5" width="10" height="20" fill="blue"/>
                </g>
                <g transform="translate(65 5)" filter="url(#shadow)">
                    <rect x="4" y="5" width="8" height="20" fill="blue"/>
                </g>
            </svg>`;
        "##)?;

        let screenshot = vm.screenshot_layout_snapshot(moli_layout::PaintViewport::new(120, 46, 1.0))?
            .expect("SVG group effects request paint");
        let raster = moli_paint::raster_snapshot(&screenshot)?;
        let pixel = |x: usize, y: usize| {
            let start = (y * raster.width as usize + x) * 4;
            &raster.rgba[start..start + 4]
        };
        assert_eq!(pixel(24, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(34, 14), [255, 255, 255, 255]);
        assert_eq!(pixel(24, 24), [255, 255, 255, 255]);
        assert_eq!(pixel(73, 14), [0, 0, 255, 255]);
        assert_eq!(pixel(81, 14), [0, 255, 0, 255]);
        assert_eq!(vm.eval(r#"JSON.stringify((b => [b.x,b.y,b.width,b.height])(document.getElementById('group').getBBox()))"#)?, "[10,5,20,20]");

        Ok::<_, anyhow::Error>(())
    }).await.expect("group effects must share a local reference box without changing geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_stroke_queries_and_paint_use_the_same_dash_lengths() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-stroke.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="100" height="60" viewBox="0 0 50 30">' +
                '<path id="shape" d="M5 10H45" pathLength="20" fill="none" stroke="blue" ' +
                'stroke-width="1" stroke-dasharray="4 4" style="stroke-width:3px"/>' +
                '</svg>';
        "#,
        )?;

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 60, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| {
            let pixel = (22 * raster.width as usize + x) * 4;
            &raster.rgba[pixel..pixel + 4]
        };
        assert_eq!(pixel(18), [0, 0, 255, 255]);
        assert_eq!(pixel(34), [255, 255, 255, 255]);
        assert_eq!(
            page_vm.vm_mut().eval(
                r#"
                const shape = document.getElementById('shape');
                JSON.stringify([shape.getTotalLength(),
                    shape.isPointInStroke({x:9,y:11}), shape.isPointInStroke({x:17,y:11}),
                    shape.isPointInStroke({x:9,y:12})])
            "#
            )?,
            "[40,true,false,false]"
        );

        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("stroke paint and hit tests should use the computed native stroke");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_coordinate_matrices_match_shape_pixels_and_boxes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-native-coordinates.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 175,
            inner_height: 110,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<div style="position:absolute;left:14px;top:10px;transform:translate(5px,3px)">' +
                '<svg width="120" height="80" viewBox="10 20 60 40" style="display:block">' +
                '<rect id="shape" x="20" y="23" width="8" height="6" fill="red" transform="translate(6 4)"/>' +
                '</svg></div>';
        "#)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(175, 110, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| {
            let pixel = (y * raster.width as usize + x) * 4;
            &raster.rgba[pixel..pixel + 4]
        };
        assert_eq!(pixel(53, 29), [255, 0, 0, 255]);
        assert_eq!(pixel(48, 29), [255, 255, 255, 255]);
        assert_eq!(
            page_vm.vm_mut().eval(r#"
                const shape = document.getElementById('shape');
                const matrix = m => [m.a,m.b,m.c,m.d,m.e,m.f];
                const rect = r => [r.x,r.y,r.width,r.height];
                JSON.stringify([matrix(shape.getCTM()), matrix(shape.getScreenCTM()),
                    rect(shape.getBoundingClientRect()), rect(shape.getBBox())]);
            "#)?,
            "[[2,0,0,2,-8,-32],[2,0,0,2,11,-19],[51,27,16,12],[20,23,8,6]]"
        );
        assert_eq!(
            page_vm.vm_mut().eval(r#"
                shape.style.transform = 'none';
                JSON.stringify([matrix(shape.getCTM()), rect(shape.getBoundingClientRect()),
                    shape.transform.baseVal.getItem(0).matrix.e]);
            "#)?,
            "[[2,0,0,2,-20,-40],[39,19,16,12],6]"
        );

        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG coordinate queries should use the measured viewport and styled geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_nested_viewports_share_group_geometry_and_clip_paint() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-nested.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 160, inner_height: 90, device_pixel_ratio: 1.0, ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = '<svg width="160" height="90" viewBox="0 0 80 45" style="display:block">' +
                '<g id="group" transform="translate(5,2)">' +
                '<svg id="nested" x="10" y="5" width="30" height="20" viewBox="0 0 15 10">' +
                '<rect id="shape" x="2" y="1" width="18" height="8" fill="lime"/>' +
                '</svg></g></svg>';
        "#)?;

        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(160, 90, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| {
            let pixel = (30 * raster.width as usize + x) * 4;
            &raster.rgba[pixel..pixel + 4]
        };
        assert_eq!(pixel(80), [0, 255, 0, 255]);
        assert_eq!(pixel(95), [255, 255, 255, 255]);
        assert_eq!(page_vm.vm_mut().eval(r#"
            const shape = document.getElementById('shape');
            const group = document.getElementById('group');
            const matrix = m => [m.a,m.b,m.c,m.d,m.e,m.f];
            const rect = r => [r.x,r.y,r.width,r.height];
            JSON.stringify([matrix(shape.getCTM()), matrix(shape.getScreenCTM()),
                rect(group.getBBox()), rect(shape.getBoundingClientRect()), rect(group.getBoundingClientRect())]);
        "#)?, "[[2,0,0,2,10,5],[4,0,0,4,30,14],[14,7,36,16],[38,18,72,32],[38,18,72,32]]");
        assert_eq!(page_vm.vm_mut().eval(r#"
            const nested = document.getElementById('nested');
            const style = getComputedStyle(nested);
            const original = [style.x,style.y,style.width,style.height];
            nested.style.cssText = 'x:0px;y:0px;width:15px;height:10px';
            JSON.stringify([original, matrix(shape.getCTM()), rect(shape.getBoundingClientRect())]);
        "#)?, r#"[["10px","5px","auto","auto"],[2,0,0,2,10,5],[38,18,72,32]]"#);

        Ok::<_, anyhow::Error>(())
    }).await.expect("nested SVG shapes should use native geometry and viewport clipping");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_use_matches_source_rules_on_private_instances_and_reuses_nodes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-native-use.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 60, inner_height: 24, device_pixel_ratio: 1.0, ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(r##"
            document.body.style.cssText = 'margin:0;background:white';
            document.head.innerHTML = '<style id="rules">#icon .glyph{fill:currentColor} #definitions .glyph{fill:yellow}</style>';
            document.body.innerHTML = '<svg width="60" height="24" style="display:block">' +
                '<defs id="definitions"><symbol id="icon" viewBox="0 0 10 10">' +
                '<rect id="source" class="glyph" width="10" height="10"/>' +
                '</symbol></defs>' +
                '<use id="left" href="#icon" x="2" y="2" width="16" height="16" color="red"/>' +
                '<use id="right" href="#icon" x="30" y="2" width="16" height="16" color="blue"/>' +
                '</svg>';
        "##)?;

        let paint = |page_vm: &mut PageVm| -> anyhow::Result<_> {
            let snapshot = page_vm.vm_mut()
                .screenshot_layout_snapshot(moli_layout::PaintViewport::new(60, 24, 1.0))?
                .expect("screenshot requests paint");
            Ok(moli_paint::raster_snapshot(&snapshot)?)
        };
        let before = paint(&mut page_vm)?;
        let pixel = |raster: &moli_paint::RasterImage, x: usize| -> [u8; 4] {
            let offset = (12 * raster.width as usize + x) * 4;
            raster.rgba[offset..offset+4].try_into().unwrap()
        };
        assert_eq!(pixel(&before, 14), [255, 0, 0, 255]);
        assert_eq!(pixel(&before, 42), [0, 0, 255, 255]);
        let dom = page_vm.vm().document_runtime.dom_host();
        let left = dom.element_handle_by_id("left").unwrap();
        let root = dom.svg_use_instance(left).unwrap().0;
        assert_eq!(page_vm.vm_mut().eval(r#"
            const leftUse = document.getElementById('left');
            const oldWidth = leftUse.getBBox().width;
            document.getElementById('source').setAttribute('width', '6');
            document.getElementById('rules').textContent = '#icon .glyph{fill:lime} #definitions .glyph{fill:yellow}';
            JSON.stringify([oldWidth, Math.round(10 * leftUse.getBBox().width), leftUse.shadowRoot]);
        "#)?, "[16,96,null]");
        let after = paint(&mut page_vm)?;
        assert_eq!(pixel(&after, 6), [0, 255, 0, 255]);
        assert_eq!(pixel(&after, 14), [255, 255, 255, 255]);
        assert_eq!(pixel(&after, 34), [0, 255, 0, 255]);
        page_vm.vm_mut().eval("document.getElementById('source').setAttribute('style', 'fill:purple')")?;
        let styled = paint(&mut page_vm)?;
        assert_eq!(pixel(&styled, 6), [128, 0, 128, 255]);
        assert_eq!(pixel(&styled, 34), [128, 0, 128, 255]);

        assert_eq!(page_vm.vm().document_runtime.dom_host().svg_use_instance(left).unwrap().0, root);
        page_vm.vm_mut().eval("leftUse.remove()")?;
        assert!(page_vm.vm().document_runtime.dom_host().node(root).is_none());
        Ok::<_, anyhow::Error>(())
    }).await.expect("native use instances should share source rules and preserve local inheritance");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_use_limits_reconciliation_to_affected_instances() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-use-source-mutation.html")?,
        );
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(
            r##"
            document.body.innerHTML = `<svg width="120" height="24" style="display:block">
                <defs>
                    <rect id="earlier" width="4" height="10"/>
                    <rect id="leaf" width="12" height="10"/>
                    <g id="wrapper"><use href="#leaf"/></g>
                    <rect id="other" width="10" height="10"/>
                </defs>
                <use id="icon" href="#wrapper" x="2" y="2"/>
                <use href="#other" x="30" y="2"/>
                <rect id="noise" x="52" width="3" height="3"/>
            </svg>`;
            const icon = document.getElementById('icon');
            const leaf = document.getElementById('leaf');
            const earlier = document.getElementById('earlier');
        "##,
        )?;
        let width = "String(icon.getBoundingClientRect().width)";
        let reconciled = |page_vm: &PageVm| {
            page_vm
                .vm()
                .document_runtime
                .take_reconciled_svg_use_count_for_test()
        };
        assert_eq!(page_vm.vm_mut().eval(width)?, "12");
        reconciled(&page_vm);

        page_vm
            .vm_mut()
            .eval("document.getElementById('noise').setAttribute('x', '53')")?;
        assert_eq!(reconciled(&page_vm), 0);

        page_vm.vm_mut().eval("leaf.setAttribute('width', '8')")?;
        assert_eq!(reconciled(&page_vm), 2);
        assert_eq!(page_vm.vm_mut().eval(width)?, "8");

        page_vm
            .vm_mut()
            .eval("document.getElementById('noise').id = 'unreferenced'")?;
        assert_eq!(reconciled(&page_vm), 0);
        page_vm.vm_mut().eval("earlier.id = 'leaf'")?;
        assert_eq!(reconciled(&page_vm), 2);
        assert_eq!(page_vm.vm_mut().eval(width)?, "4");
        page_vm.vm_mut().eval("earlier.remove()")?;
        assert_eq!(reconciled(&page_vm), 2);
        assert_eq!(page_vm.vm_mut().eval(width)?, "8");

        page_vm
            .vm_mut()
            .eval("icon.setAttribute('href', '#other')")?;
        assert_eq!(reconciled(&page_vm), 1);
        assert_eq!(page_vm.vm_mut().eval(width)?, "10");
        page_vm.vm_mut().eval("leaf.setAttribute('width', '7')")?;
        assert_eq!(reconciled(&page_vm), 1);
        assert_eq!(page_vm.vm_mut().eval(width)?, "10");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG content changes should reconcile the consumers of that source");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_use_retries_an_over_budget_source_after_it_shrinks() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-use-budget.html")?,
        );
        page.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 72,
            inner_height: 24,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page.vm_mut().eval(
            r##"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg id="svg" width="72" height="24">
              <defs><g id="large"></g><rect id="other" width="8" height="12"/></defs>
              <rect id="noise" x="65" width="3" height="3"/>
            </svg>`;
            const byId = id => document.getElementById(id);
            const large = byId('large');
            const svg = byId('svg');
            large.innerHTML = '<rect/>'.repeat(65535)
                + '<rect width="12" height="12" fill="red"/>';
            const small = document.createElementNS(svg.namespaceURI, 'rect');
            small.setAttribute('width', '12');
            small.setAttribute('height', '12');
            small.setAttribute('fill', 'red');
            svg.insertAdjacentHTML('beforeend', '<use id="icon" href="#large"/>');
            const icon = byId('icon');
            const width = node => node.getBBox().width;
            const observer = new MutationObserver(() => {});
            observer.observe(large, {childList:true});
        "##,
        )?;
        assert_eq!(page.vm_mut().eval("width(icon)")?, "0");
        let reconciled = |page: &PageVm| {
            page.vm()
                .document_runtime
                .take_reconciled_svg_use_count_for_test()
        };
        reconciled(&page);
        page.vm_mut()
            .eval("byId('noise').setAttribute('width','4')")?;
        assert_eq!(reconciled(&page), 0);

        // Bulk removal leaves the ID binding stable and publishes a single
        // mutation record even with enough children to exceed the SVG budget.
        assert_eq!(
            page.vm_mut().eval(
                r#"
                large.replaceChildren(small);
                const records = observer.takeRecords();
                JSON.stringify([width(icon), records.length, records[0].addedNodes.length,
                    records[0].removedNodes.length])
                "#
            )?,
            "[12,1,1,65536]"
        );
        assert_eq!(reconciled(&page), 2);
        assert_eq!(
            page.vm_mut().eval(
                r##"
            svg.insertAdjacentHTML('beforeend', '<use id="fresh" href="#large" x="24"/>');
            JSON.stringify([width(icon), width(byId('fresh'))])
        "##
            )?,
            "[12,12]"
        );
        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(72, 24, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for x in [6, 30] {
            let offset = (6 * raster.width as usize + x) * 4;
            assert_eq!(raster.rgba[offset..offset + 4], [255, 0, 0, 255]);
        }

        page.vm_mut().eval(
            r##"
            icon.setAttribute('href', '#other');
            byId('fresh').remove();
        "##,
        )?;
        reconciled(&page);
        assert_eq!(
            page.vm_mut()
                .eval("small.setAttribute('width','16'); width(icon)")?,
            "8"
        );
        assert_eq!(reconciled(&page), 0);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("a resolved use can recover after exceeding the instance budget");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_inline_svg_outer_boxes_defer_scene_decoding() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-outer-boxes.html")?,
        );
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 500,
            inner_height: 160,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(&format!(
            "{SVG_PUBLICATION_FIXTURE}\ninstallSvgLayoutPublication()"
        ))?;
        page_vm.vm_mut().eval(
            r#"
            document.getElementById('html').textContent = 'Body text';
            const title = document.createElementNS('http://www.w3.org/2000/svg', 'title');
            title.textContent = 'Icon label';
            document.getElementById('scene').prepend(title);
        "#,
        )?;
        let parsed = crate::layout_renderer::svg_scene_count();
        let boxes = r#"
            JSON.stringify([
                document.getElementById('html').getBoundingClientRect().width,
                document.getElementById('scene').getBoundingClientRect().width,
                document.getElementById('scene').getBoundingClientRect().height,
                document.getElementById('shape').getBBox().width,
            ])
        "#;
        assert_eq!(page_vm.vm_mut().eval(boxes)?, "[80,200,100,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed);
        assert_eq!(
            page_vm.vm_mut().eval("document.body.innerText")?,
            "Body text"
        );
        assert_eq!(
            crate::layout_renderer::svg_scene_count(),
            parsed,
            "text nodes do not need SVG object quads"
        );
        let passes = page_vm.vm().layout_pass_observability_for_test().1;

        let child_geometry = r#"
            JSON.stringify((r => [r.x,r.y,r.width,r.height])(
                document.getElementById('shape').getBoundingClientRect()
            ))
        "#;
        assert_eq!(page_vm.vm_mut().eval(child_geometry)?, "[110,50,10,10]");
        assert_eq!(page_vm.vm_mut().eval(child_geometry)?, "[110,50,10,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1, passes);

        page_vm.vm_mut().eval("mutateSvgLayoutPublication()")?;
        assert_eq!(page_vm.vm_mut().eval(boxes)?, "[300,200,100,100]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(page_vm.vm_mut().eval(child_geometry)?, "[330,50,100,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(500, 160, 1.0))?
            .expect("screenshot requests paint");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = (55 * raster.width as usize + 335) * 4;
        assert_eq!(&raster.rgba[pixel..pixel + 4], [0, 255, 0, 255]);
        assert_eq!(page_vm.vm_mut().eval(child_geometry)?, "[330,50,100,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 3);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("only SVG descendant queries and paint need a decoded scene");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_inline_svg_geometry_decodes_only_the_queried_scene_in_a_frame() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-embedded-geometry.html")?,
        );
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(r#"
            document.body.innerHTML = '<iframe id="frame" style="width:300px;height:200px"></iframe>';
            const child = document.getElementById('frame').contentDocument;
            child.body.style.margin = '0';
            child.body.innerHTML =
                '<svg style="display:contents">' +
                '<svg id="scene" style="display:block;width:120px;height:80px;zoom:2;border:1px solid;padding:3px">' +
                '<svg x="10" y="20" width="40" height="30">' +
                '<rect x="2" y="3" width="25" height="15"/></svg></svg></svg>' +
                '<svg width="5" height="5"><rect width="5" height="5"/></svg>'.repeat(499);
        "#)?;
        let parsed = crate::layout_renderer::svg_scene_count();
        assert_eq!(
            page_vm.vm_mut().eval("child.getElementById('scene').getBoundingClientRect().width")?,
            "256"
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed);
        let passes = page_vm.vm().layout_pass_observability_for_test().1;
        assert_eq!(
            page_vm.vm_mut().eval(r#"
                const range = child.createRange();
                range.selectNode(child.querySelector('rect'));
                JSON.stringify((r => [r.x, r.y, r.width, r.height])(range.getBoundingClientRect()))
            "#)?,
            "[32,54,50,30]"
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1, passes);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("an SVG range prepares only its scene and reuses the frame layout");
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_inline_svg_range_geometry_follows_transform_and_scroll() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-range-projection.html")?,
        );
        page_vm.set_scrollbars_hidden(true)?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        page_vm.vm_mut().eval(
            r#"
            document.head.innerHTML =
                '<style>html,body{margin:0}body{height:2000px}svg{display:block}</style>';
            const scene = '<svg width="120" height="60">' +
                '<rect x="10" y="20" width="10" height="10"/>' +
                '<rect x="30" y="20" width="10" height="10"/></svg>';
            document.body.innerHTML =
                '<div id="wrapper" style="transform:translate(0px,0px)">' +
                scene.repeat(2) + '</div>';
            const wrapper = document.getElementById('wrapper');
            const range = document.createRange();
            range.selectNodeContents(wrapper);
            const readRects = () => JSON.stringify(Array.from(range.getClientRects())
                .filter(r => r.width === 10 && r.height === 10)
                .map(r => [r.x, r.y, r.width, r.height]));
        "#,
        )?;
        let parsed = crate::layout_renderer::svg_scene_count();
        const INITIAL: &str = "[[10,20,10,10],[30,20,10,10],[10,80,10,10],[30,80,10,10]]";
        assert_eq!(page_vm.vm_mut().eval("readRects()")?, INITIAL);
        let passes = page_vm.vm().layout_pass_observability_for_test().1;
        let solves = crate::layout_renderer::svg_solve_count();
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        assert_eq!(page_vm.vm_mut().eval("readRects()")?, INITIAL);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);

        assert_eq!(
            page_vm
                .vm_mut()
                .eval("wrapper.style.transform='translate(17px,23px)';readRects()")?,
            "[[27,43,10,10],[47,43,10,10],[27,103,10,10],[47,103,10,10]]"
        );
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 4);
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves);

        assert_eq!(
            page_vm.vm_mut().eval("scrollTo(0,30);readRects()")?,
            "[[27,13,10,10],[47,13,10,10],[27,73,10,10],[47,73,10,10]]"
        );
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1, passes);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 4);
        assert_eq!(crate::layout_renderer::svg_solve_count(), solves);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("batched SVG geometry tracks transform and scroll in one layout publication");
}

#[tokio::test(flavor = "current_thread")]
async fn ondemand_inline_svg_decodes_the_frozen_scene_after_a_live_move() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/frozen-svg-input.html")?,
        );
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Lazy);
        let vm = page_vm.vm_mut();
        vm.eval(
            r#"
            document.body.style.margin = '0';
            document.body.innerHTML =
                '<svg style="display:block" width="100" height="40">' +
                '<rect id="shape" x="10" y="5" width="12" height="10"/></svg>' +
                '<svg id="other" style="display:block" width="100" height="40">' +
                '<rect id="neighbor" x="5" y="7" width="10" height="10"/></svg>';
            const shape = document.getElementById('shape');
            const other = document.getElementById('other');
            const neighbor = document.getElementById('neighbor');
            const rect = node => JSON.stringify((r => [r.x, r.y, r.width, r.height])(
                node.getBoundingClientRect()
            ));
        "#,
        )?;
        let parsed = crate::layout_renderer::svg_scene_count();
        assert_eq!(vm.eval("rect(other)")?, "[0,40,100,40]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed);
        let passes = vm.layout_pass_observability_for_test().1;
        vm.eval("shape.setAttribute('width','48'); other.append(shape)")?;

        assert_eq!(vm.eval("rect(shape)")?, "[10,5,12,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(vm.eval("rect(shape)")?, "[10,5,12,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(vm.eval("rect(neighbor)")?, "[5,47,10,10]");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        assert_eq!(vm.layout_pass_observability_for_test().1, passes);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("Lazy geometry decodes the input and source identities from its snapshot");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_capture_decodes_only_the_effective_paint_region() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page_vm = test_page_vm_with_loader_and_document_url(
                &loader,
                Vec::new(),
                Url::parse("https://example.com/inline-svg-capture-region.html")?,
            );
            let viewport = moli_layout::LayoutViewport::new(160, 100, 1.0);
            page_vm.set_scrollbars_hidden(true)?;
            page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: viewport.css_width,
                inner_height: viewport.css_height,
                device_pixel_ratio: 1.0,
                ..Default::default()
            }))?;
            page_vm.vm_mut().set_layout_policy(policy);
            let vm = page_vm.vm_mut();
            vm.eval(
                r#"
                const icon = (top, fill) => '<svg width="20" height="20" ' +
                    'style="position:absolute;top:' + top + 'px;left:0">' +
                    '<rect width="20" height="20" fill="' + fill + '"/></svg>';
                document.body.style.margin = '0';
                const frame = (id, top) => '<iframe id="' + id + '" style="position:absolute;' +
                    'left:50px;top:' + top + 'px;width:80px;height:80px;border:0"></iframe>';
                document.body.innerHTML = icon(10, 'red') + frame('near', 10) + frame('far', 250) +
                    '<div style="position:absolute;top:0;left:30px;width:20px;height:10px;' +
                    'overflow:hidden">' + icon(30, 'lime') + '</div>' +
                    '<svg width="20" height="20" style="position:absolute;top:110px;left:135px;' +
                    'filter:drop-shadow(0 -25px 0 magenta)">' +
                    '<rect width="20" height="20" fill="blue"/></svg>' +
                    Array.from({length:64}, (_, i) => icon(400 + 25*i, 'blue')).join('');
                const install = (id, contents) => {
                    const child = document.getElementById(id).contentDocument;
                    child.body.style.margin = '0';
                    child.body.innerHTML = contents;
                };
                install('near', icon(5, 'lime') + icon(40, 'blue') + icon(100, 'red'));
                install('far', icon(5, 'lime'));
            "#,
            )?;
            let parsed = crate::layout_renderer::svg_scene_count();

            let shot = vm
                .screenshot_layout_snapshot(viewport)?
                .expect("viewport screenshot");
            assert_eq!(
                crate::layout_renderer::svg_scene_count(),
                parsed + 4,
                "{policy:?}"
            );

            let screen = moli_paint::raster_snapshot(&shot)?;
            let pixel = (20 * screen.width as usize + 55) * 4;
            assert_eq!(&screen.rgba[pixel..pixel + 4], [0, 255, 0, 255]);
            let shadow = (90 * screen.width as usize + 140) * 4;
            assert_eq!(&screen.rgba[shadow..shadow + 4], [255, 0, 255, 255]);

            let clip = moli_layout::LayoutRect::new(50.0, 10.0, 80.0, 20.0);
            let shot = vm
                .paint_layout_snapshot_with_capture(
                    viewport,
                    moli_layout::LayoutFlushReason::Screenshot,
                    moli_layout::PaintCaptureRequest::page_clip(clip, 1.0),
                    crate::native_bridge::LayoutPublicationRequest::Transient,
                    None,
                )?
                .expect("clipped screenshot");
            assert_eq!(
                crate::layout_renderer::svg_scene_count(),
                parsed + 5,
                "{policy:?}"
            );
            let crop = moli_paint::raster_snapshot(&shot)?;
            for (y, row) in crop.rgba.as_chunks::<{ 80 * 4 }>().0.iter().enumerate() {
                let start = ((10 + y) * screen.width as usize + 50) * 4;
                assert_eq!(row, &screen.rgba[start..start + row.len()]);
            }

            let shot = vm
                .paint_layout_snapshot_with_capture(
                    viewport,
                    moli_layout::LayoutFlushReason::Screenshot,
                    moli_layout::PaintCaptureRequest::full_document(),
                    crate::native_bridge::LayoutPublicationRequest::Transient,
                    None,
                )?
                .expect("full-page screenshot");
            assert_eq!(
                crate::layout_renderer::svg_scene_count(),
                parsed + 5 + 69,
                "{policy:?}"
            );
            let full = moli_paint::raster_snapshot(&shot)?;
            let pixel = (260 * full.width as usize + 55) * 4;
            assert_eq!(&full.rgba[pixel..pixel + 4], [0, 255, 0, 255]);
            for (y, row) in screen.rgba.as_chunks::<{ 160 * 4 }>().0.iter().enumerate() {
                let start = y * full.width as usize * 4;
                assert_eq!(row, &full.rgba[start..start + row.len()]);
            }

            #[cfg(feature = "ace-protocol")]
            {
                vm.eval("document.querySelector('svg rect').id = 'cropTarget'")?;
                let source = vm.document_runtime.get_element_by_id("cropTarget").unwrap();
                let parsed = crate::layout_renderer::svg_scene_count();
                let bounds = vm.node_screenshot_clip(source, viewport)?;
                assert_eq!(
                    [bounds.x, bounds.y, bounds.width, bounds.height],
                    [0.0, 10.0, 20.0, 20.0]
                );
                assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("viewport, clipped, and full-page captures select their own SVG scenes");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_and_iframe_borders_paint_without_preparing_contents() {
    use moli_layout::{LayoutFlushReason, LayoutRect, LayoutViewport, PaintCaptureRequest};

    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
            let mut page_vm = test_page_vm_with_loader_and_document_url(
                &loader, Vec::new(), Url::parse("https://example.com/replaced-border.html")?,
            );
            let viewport = LayoutViewport::new(180, 100, 1.0);
            page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
                inner_width: viewport.css_width,
                inner_height: viewport.css_height,
                device_pixel_ratio: 1.0,
                ..Default::default()
            }))?;
            page_vm.vm_mut().set_layout_policy(policy);
            let vm = page_vm.vm_mut();
            vm.eval(r#"
                document.body.style.margin = '0';
                document.body.innerHTML = '<style>svg,iframe{position:absolute;top:0;width:40px;height:40px;' +
                    'border:20px solid blue;overflow:hidden} svg{left:0}iframe{left:90px}</style>' +
                    '<svg><rect width="40" height="40" fill="red"/></svg><iframe id="frame"></iframe>';
                const child = document.getElementById('frame').contentDocument;
                child.body.style.margin = '0';
                child.body.innerHTML = '<svg width="40" height="40"><rect width="40" height="40" fill="lime"/></svg>';
            "#)?;
            let count = crate::layout_renderer::svg_scene_count();
            let clip = LayoutRect::new(0.0, 0.0, 180.0, 8.0);
            let border = vm.paint_layout_snapshot_with_capture(
                viewport, LayoutFlushReason::Screenshot, PaintCaptureRequest::page_clip(clip, 1.0),
                crate::native_bridge::LayoutPublicationRequest::Screen, None,
            )?.expect("border capture");
            assert_eq!(crate::layout_renderer::svg_scene_count(), count, "{policy:?}");
            let layouts = vm.layout_pass_observability_for_test().1;
            assert_eq!(vm.eval("child.querySelector('svg').getBoundingClientRect().width")?, "40");
            assert_eq!(vm.layout_pass_observability_for_test().1, layouts);
            assert_eq!(crate::layout_renderer::svg_scene_count(), count);
            let border = moli_paint::raster_snapshot(&border)?;
            let screen = vm.screenshot_layout_snapshot(viewport)?.expect("screen capture");
            assert_eq!(crate::layout_renderer::svg_scene_count(), count + 2, "{policy:?}");
            let screen = moli_paint::raster_snapshot(&screen)?;
            assert_eq!(border.rgba, screen.rgba[..border.rgba.len()]);
            for (x, rgba) in [(35, [255, 0, 0, 255]), (120, [0, 255, 0, 255])] {
                let pixel = (35 * screen.width as usize + x) * 4;
                assert_eq!(&screen.rgba[pixel..pixel+4], rgba);
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("CSS border paint has no SVG or frame content dependency");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn realtime_screencast_decodes_new_svg_content_as_it_scrolls_into_view() {
    run_page_vm_async_test(async move {
        use moli_layout::{LayoutFlushReason, LayoutViewport, PaintCaptureRequest};

        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/retained-svg-screen-paint.html")?,
        );
        let viewport = LayoutViewport::new(160, 100, 1.0);
        page_vm.set_scrollbars_hidden(true)?;
        page_vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: viewport.css_width,
            inner_height: viewport.css_height,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))?;
        page_vm.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
        let vm = page_vm.vm_mut();
        vm.eval(r#"
            document.body.style.cssText = 'margin:0;height:1000px';
            document.body.innerHTML =
                '<svg style="display:block" width="20" height="20"><rect id="shape" width="20" height="20" fill="red"/></svg>' +
                '<iframe id="frame" style="position:absolute;top:300px;left:0;width:60px;height:60px;border:0"></iframe>';
            const child = document.getElementById('frame').contentDocument;
            child.body.style.margin = '0';
            child.body.innerHTML = '<svg style="display:block" width="20" height="20"><rect width="20" height="20" fill="blue"/></svg>';
        "#)?;
        let parsed = crate::layout_renderer::svg_scene_count();
        let session = crate::runtime::RendererScreencastPaintSession::default();
        let capture = |vm: &mut crate::script_vm::ScriptVm| -> anyhow::Result<_> {
            let frame = vm.paint_current_screen_layout(
                Some(&session),
                viewport,
                PaintCaptureRequest::viewport(),
                LayoutFlushReason::Screencast,
            )?.expect("retained screen paint");
            Ok(moli_paint::raster_snapshot(&frame)?)
        };
        let first = capture(vm)?;
        assert_eq!(&first.rgba[..4], [255, 0, 0, 255]);
        assert_eq!(vm.eval("document.getElementById('shape').getBoundingClientRect().width")?, "20");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        let passes = vm.layout_pass_observability_for_test().1;
        assert_eq!(capture(vm)?.rgba, first.rgba);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);

        vm.eval("scrollTo(0, 300)")?;
        let scrolled = capture(vm)?;
        assert_eq!(&scrolled.rgba[..4], [0, 0, 255, 255]);
        assert_eq!(vm.eval("child.querySelector('rect').getBoundingClientRect().width")?, "20");
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        assert_eq!(vm.layout_pass_observability_for_test().1, passes);
        vm.eval("scrollTo(0, 0)")?;
        assert_eq!(capture(vm)?.rgba, first.rgba);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        assert_eq!(vm.layout_pass_observability_for_test().1, passes);

        vm.eval("document.getElementById('shape').setAttribute('fill','lime')")?;
        assert_eq!(&capture(vm)?.rgba[..4], [0, 255, 0, 255]);
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 3);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("screen paint reuses decoded scenes until the layout inputs change");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_negative_intrinsic_lengths_respect_css_viewport_sizes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-viewport-sizes.html")?,
        );
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/inline-svg-viewport-sizes.js"
        ));
        let metadata: serde_json::Value = serde_json::from_str(&page_vm.vm_mut().eval(
            &format!("{fixture}\nJSON.stringify(installSvgViewportSizes())"),
        )?)?;
        let viewport = moli_layout::PaintViewport::new(
            metadata["width"].as_u64().unwrap() as u32,
            metadata["height"].as_u64().unwrap() as u32,
            1.0,
        );
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(viewport)?
            .unwrap();
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for case in metadata["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let observed: serde_json::Value =
                serde_json::from_str(&page_vm.vm_mut().eval(&format!(
                    "JSON.stringify(readSvgViewportSize({}))",
                    serde_json::to_string(name)?
                ))?)?;
            assert_eq!(
                observed,
                json!([0, case["top"], case["size"][0], case["size"][1]]),
                "{name}"
            );
            let y = case["top"].as_u64().unwrap() as usize + 10;
            let offset = (y * raster.width as usize + 10) * 4;
            let visible =
                case["size"][0].as_u64().unwrap() > 0 && case["size"][1].as_u64().unwrap() > 0;
            assert_eq!(
                &raster.rgba[offset..offset + 4],
                if visible {
                    &[255, 0, 0, 255]
                } else {
                    &[255, 255, 255, 255]
                },
                "{name} paint"
            );
        }
        for (width, expected) in [("", 0), ("80px", 80), ("", 0)] {
            page_vm.vm_mut().eval(&format!(
                "document.getElementById('svg-viewport-css-width').style.width={};'changed'",
                serde_json::to_string(width)?,
            ))?;
            let snapshot = page_vm
                .vm_mut()
                .screenshot_layout_snapshot(viewport)?
                .unwrap();
            assert_eq!(
                page_vm
                    .vm_mut()
                    .eval("readSvgViewportSize('css-width')[2]")?,
                expected.to_string(),
                "changing CSS must reveal or override the negative intrinsic width",
            );
            let raster = moli_paint::raster_snapshot(&snapshot)?;
            let top = metadata["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["name"] == "css-width")
                .unwrap()["top"]
                .as_u64()
                .unwrap() as usize;
            let offset = ((top + 10) * raster.width as usize + 10) * 4;
            assert_eq!(
                &raster.rgba[offset..offset + 4],
                if expected > 0 {
                    &[255, 0, 0, 255]
                } else {
                    &[255, 255, 255, 255]
                }
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline SVG negative sizes must match Chromium geometry and paint");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_zoom_preserves_font_and_stroke_user_units() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-scene-units.html")?,
        );
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/inline-svg-scene-inputs.js"
        ));
        let metadata = page_vm.vm_mut().eval(&format!(
            "{fixture}\nJSON.stringify(installSvgSceneInputs('units'))"
        ))?;
        let metadata: serde_json::Value = serde_json::from_str(&metadata)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(
                metadata["width"].as_u64().unwrap() as u32,
                metadata["height"].as_u64().unwrap() as u32,
                1.0,
            ))?
            .unwrap();
        let parsed = crate::layout_renderer::svg_scene_count();
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for case in metadata["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let observed = page_vm.vm_mut().eval(&format!(
                "JSON.stringify(svgSceneInputRects({}))",
                serde_json::to_string(name)?
            ))?;
            let observed: serde_json::Value = serde_json::from_str(&observed)?;
            assert!(
                observed["target"][2].as_f64().unwrap() > 0.0,
                "{name}: {observed}"
            );
            for (target, reference) in observed["target"]
                .as_array()
                .unwrap()
                .iter()
                .zip(observed["reference"].as_array().unwrap())
            {
                assert!(
                    (target.as_f64().unwrap() - reference.as_f64().unwrap()).abs() < 0.01,
                    "{name}: {observed}"
                );
            }
            let top = case["top"].as_u64().unwrap() as usize;
            let mut ink = 0_u64;
            for y in top..top + 140 {
                for x in 0..200 {
                    let target = (y * raster.width as usize + x) * 4;
                    let reference = (y * raster.width as usize + x + 240) * 4;
                    let target_pixel = &raster.rgba[target..target + 4];
                    let reference_pixel = &raster.rgba[reference..reference + 4];
                    // Equivalent transforms can round glyph edge coverage
                    // to adjacent 8-bit values at different raster positions.
                    assert!(
                        target_pixel
                            .iter()
                            .zip(reference_pixel)
                            .all(|(&a, &b)| a.abs_diff(b) <= 1),
                        "{name} pixel ({x},{y}): {target_pixel:?} != {reference_pixel:?}"
                    );
                    ink += u64::from(255 - raster.rgba[reference]);
                }
            }
            assert!(
                ink > 1000,
                "{name}: reference must contain visible glyphs or strokes"
            );
        }
        assert_eq!(
            crate::layout_renderer::svg_scene_count(),
            parsed,
            "clean SVG reads must reuse the scene publication"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG zoom must match equivalent outer transforms in geometry and pixels");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_final_styles_do_not_become_author_selector_attributes() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-original-attributes.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.head.innerHTML = '<style>html,body{margin:0;background:white}svg{display:block}</style>';
            document.body.innerHTML = `<svg width="100" height="50">
              <style>rect[style]{transform:matrix(1,0,0,1,40,0);fill:blue!important}rect[id]{transform:matrix(1,0,0,1,60,0)}</style>
              <rect width="20" height="20" fill="red"/>
            </svg>`;
            'installed'
        "##)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 50, 1.0))?.unwrap();
        assert_eq!(page_vm.vm_mut().eval("JSON.stringify((r=>[r.x,r.y,r.width,r.height])(document.querySelector('rect').getBoundingClientRect()))")?, "[0,0,20,20]");
        assert_eq!(page_vm.vm_mut().eval("document.querySelector('rect').getAttributeNames().join(',')")?, "width,height,fill");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize| &raster.rgba[(10 * raster.width as usize + x) * 4..][..4];
        assert_eq!(pixel(10), [255, 0, 0, 255]);
        assert_eq!(pixel(50), [255, 255, 255, 255]);
        assert_eq!(pixel(70), [255, 255, 255, 255]);
        Ok::<_, anyhow::Error>(())
    }).await.expect("final SVG styles must not change selector matching");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_dense_source_keeps_its_original_input_budget() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-dense.html")?,
        );
        page_vm.vm_mut().eval(r#"
            document.head.innerHTML = '<style>html,body{margin:0;background:white}svg{display:block}</style>';
            document.body.innerHTML = '<svg width="100" height="100">' + '<circle r="1"></circle>'.repeat(30000) + '</svg>';
            'installed'
        "#)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(100, 100, 1.0))?.unwrap();
        assert!(snapshot.diagnostics.iter().all(|diagnostic| {
            diagnostic.code != "replaced-content-placeholder"
                && diagnostic.code != "svg-resource-unsupported"
        }));
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        // The sampled quarter-circle edge is antialiased; repeated source-over
        // composition can round to 1 rather than exactly 0.
        assert!(raster.rgba[..3].iter().all(|channel| *channel <= 2));
        assert_eq!(raster.rgba[3], 255);
        Ok::<_, anyhow::Error>(())
    }).await.expect("derived styles must not consume the encoded SVG input budget");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_batch_geometry_uses_one_frozen_scene() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-frozen-geometry.html")?,
        );
        page_vm.vm_mut().eval(&format!(
            "{SVG_PUBLICATION_FIXTURE}\ninstallSvgLayoutPublication()"
        ))?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let before = page_vm.vm().layout_pass_observability_for_test().1;
        let parsed = crate::layout_renderer::svg_scene_count();
        let initial = page_vm
            .vm_mut()
            .eval("JSON.stringify(readSvgLayoutPublication())")?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&initial)?,
            json!({
                "htmlBefore":80,"svg":[100,40,200,100],"object":[110,50,10,10],"shapeCount":1,
                "range":[110,50,10,10],"rangeCount":1000,"htmlAfter":80,
            })
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 1,
            "the first geometry demand must publish once, including all SVG sources"
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        let publications = page_vm
            .vm()
            .layout_snapshot_cache_observability_for_test()
            .2;

        // An unrelated HTML change must not turn an SVG read into a page refresh.
        page_vm
            .vm_mut()
            .eval("document.getElementById('html').style.width='300px';'changed'")?;
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("JSON.stringify(readSvgLayoutPublication())")?,
            initial
        );
        page_vm.vm_mut().eval("mutateSvgLayoutPublication()")?;
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("JSON.stringify(readSvgLayoutPublication())")?,
            initial,
            "single-source and Range reads must use the same old publication"
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 1
        );
        assert_eq!(
            page_vm
                .vm()
                .layout_snapshot_cache_observability_for_test()
                .2,
            publications
        );
        assert_eq!(
            crate::layout_renderer::svg_scene_count(),
            parsed + 1,
            "1000 dirty SVG sources must not be reparsed by geometry reads"
        );

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(500, 160, 1.0))?
            .expect("fresh screenshot");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for (x, y, color) in [(250, 10, [255, 0, 0, 255]), (335, 55, [0, 255, 0, 255])] {
            let offset = (y * raster.width as usize + x) * 4;
            assert_eq!(&raster.rgba[offset..offset + 4], color);
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                &page_vm
                    .vm_mut()
                    .eval("JSON.stringify(readSvgLayoutPublication())")?
            )?,
            json!({
                "htmlBefore":300,"svg":[300,40,200,100],"object":[330,50,100,10],"shapeCount":1,
                "range":[310,50,120,10],"rangeCount":1000,"htmlAfter":300,
            })
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 2
        );
        assert_eq!(
            page_vm
                .vm()
                .layout_snapshot_cache_observability_for_test()
                .2,
            publications + 1
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG single and batch queries must only consume the frozen publication");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_reveal_waits_for_visual_publication() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-hidden-chart.html")?,
        );
        page_vm.vm_mut().eval(r#"
            document.head.innerHTML = '<style>html,body{margin:0}#container{width:250px}.hidden{display:none}svg{font:12px "DejaVu Sans"}</style>';
            document.body.innerHTML = '<div id="container"><svg class="hidden"><g><text>Code review</text></g></svg></div>';
            'installed'
        "#)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        assert_eq!(page_vm.vm_mut().eval("document.getElementById('container').clientWidth")?, "250");
        let passes = page_vm.vm().layout_pass_observability_for_test().1;
        let hidden = page_vm.vm_mut().eval(r#"(() => {
            const svg=document.querySelector('svg'), text=svg.querySelector('text');
            svg.classList.remove('hidden');
            text.setAttribute('x','40'); text.setAttribute('y','50');
            const r=text.getBoundingClientRect();
            return JSON.stringify([r.x,r.y,r.width,r.height]);
        })()"#)?;
        assert_eq!(hidden,"[0,0,0,0]","revealing SVG must not refresh old geometry");
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1,passes);
        page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(400,150,1.0))?;
        let measured = page_vm.vm_mut().eval(r#"JSON.stringify((r=>[r.x,r.y,r.width,r.height])(document.querySelector('text').getBoundingClientRect()))"#)?;
        let measured: Vec<f64> = serde_json::from_str(&measured)?;
        assert!(measured[0] > 39.0 && measured[1] > 30.0,"{measured:?}");
        assert!(measured[2] > 50.0 && measured[3] > 8.0,"{measured:?}");
        assert_eq!(page_vm.vm().layout_pass_observability_for_test().1,passes+1);
        Ok::<_, anyhow::Error>(())
    }).await.expect("revealed SVG must become measurable only after a new publication");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn inline_svg_screencast_publishes_changed_geometry_and_skips_clean_polls() {
    use crate::runtime::{
        RendererCaptureScreencastFrameReply as Reply, RendererCaptureScreencastFrameRequest,
        RendererScreenshotFormat,
    };
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-screencast-publication.html")?,
        );
        page_vm.vm_mut().eval(&format!(
            "{SVG_PUBLICATION_FIXTURE}\ninstallSvgLayoutPublication()"
        ))?;
        let request = |known_visual_state| RendererCaptureScreencastFrameRequest {
            base_background_color: [255; 4],
            format: RendererScreenshotFormat::Png,
            quality: 100,
            optimize_for_speed: true,
            max_width: None,
            max_height: None,
            known_visual_state,
            paint_session: Default::default(),
        };
        let before = page_vm.vm().layout_pass_observability_for_test().1;
        let parsed = crate::layout_renderer::svg_scene_count();
        let Reply::Captured(first) = page_vm.capture_screencast_frame(request(None))? else {
            panic!("first screencast must capture");
        };
        let initial = page_vm
            .vm_mut()
            .eval("JSON.stringify(readSvgLayoutPublication())")?;
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 1
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        assert_eq!(
            page_vm.capture_screencast_frame(request(Some(first.visual_state.clone())))?,
            Reply::Unchanged
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 1
        );

        page_vm.vm_mut().eval("mutateSvgLayoutPublication()")?;
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("JSON.stringify(readSvgLayoutPublication())")?,
            initial
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 1
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 1);
        let Reply::Captured(second) =
            page_vm.capture_screencast_frame(request(Some(first.visual_state)))?
        else {
            panic!("changed SVG and HTML must capture one new frame");
        };
        let measured: serde_json::Value = serde_json::from_str(
            &page_vm
                .vm_mut()
                .eval("JSON.stringify(readSvgLayoutPublication())")?,
        )?;
        assert_eq!(measured["htmlBefore"], 300);
        assert_eq!(measured["htmlAfter"], 300);
        assert_eq!(measured["object"], json!([330, 50, 100, 10]));
        assert_eq!(measured["range"], json!([310, 50, 120, 10]));
        let raster = moli_image::decode_png(&second.image.bytes)?;
        let offset = (55 * raster.width as usize + 335) * 4;
        assert_eq!(&raster.rgba[offset..offset + 4], [0, 255, 0, 255]);
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 2
        );
        assert_eq!(crate::layout_renderer::svg_scene_count(), parsed + 2);
        assert_eq!(
            page_vm.capture_screencast_frame(request(Some(second.visual_state)))?,
            Reply::Unchanged
        );
        assert_eq!(
            page_vm.vm().layout_pass_observability_for_test().1,
            before + 2
        );
        assert_eq!(
            crate::layout_renderer::svg_scene_count(),
            parsed + 2,
            "clean screencast polls must not rebuild or reparse the scene"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("screencast must own SVG refreshes just as it owns HTML refreshes");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_geometry_keeps_clipped_and_flattened_source_elements() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-source-geometry.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.head.innerHTML = '<style>html,body{margin:0}svg{display:block}</style>';
            document.body.innerHTML = `<svg width="300" height="150">
              <defs><clipPath id="empty"/></defs>
              <g id="group"><rect id="clipped" x="10" y="20" width="30" height="40" clip-path="url(#empty)"/></g>
              <svg id="nested" x="10" y="20" width="100" height="80" overflow="visible">
                <rect id="same" x="2" y="3" width="30" height="40"/>
                <rect id="same" x="40" y="3" width="10" height="40"/>
              </svg>
            </svg>`;
            'installed'
        "##)?;
        page_vm.vm_mut().sync_live_document_style_sources();

        let snapshot = page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(300, 150, 1.0))?
            .expect("paint projection requested");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let at = (21 * raster.width as usize + 11) * 4;
        assert_eq!(&raster.rgba[at..at + 4], [255, 255, 255, 255]);

        assert_eq!(page_vm.vm_mut().eval(r#"JSON.stringify(['#clipped','#group','#nested'].flatMap(s=>[...document.querySelectorAll(s)]).concat([...document.querySelectorAll('#same')]).map(e=>{const r=e.getBoundingClientRect();return [r.x,r.y,r.width,r.height]}))"#)?,
            "[[10,20,30,40],[10,20,30,40],[12,23,48,40],[12,23,30,40],[50,23,10,40]]");
        Ok::<_, anyhow::Error>(())
    }).await.expect("object geometry must not depend on retained paint nodes or unique author IDs");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_client_rects_include_graphics_text_and_viewport_transforms() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-client-rects.html")?,
        );
        page_vm.vm_mut().eval(&format!(
            "document.documentElement.innerHTML = {}; 'installed'",
            serde_json::to_string(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/inline-svg-client-rects.html")))?,
        ))?;
        page_vm.vm_mut().sync_live_document_style_sources();
        page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?;
        let result = page_vm.vm_mut().eval(r#"JSON.stringify(Object.fromEntries(
            ['scene','shape','axis','hidden','transparent','nested','nested-shape','clipped','label','group'].map(id => {
                const e=document.getElementById(id), r=e.getBoundingClientRect();
                return [id, {rect:[r.x,r.y,r.width,r.height],count:e.getClientRects().length}];
            })))"#)?;
        let values: serde_json::Value = serde_json::from_str(&result)?;
        // Chromium 145.0.7632.116, with the same fixture and installed font.
        for (id, expected) in [
            ("scene", [40.0, 30.0, 300.0, 200.0]),
            ("shape", [70.0, 84.0, 60.0, 30.0]),
            ("axis", [70.0, 144.0, 160.0, 0.0]),
            ("transparent", [240.0, 50.0, 40.0, 20.0]),
            ("nested", [188.0, 122.0, 40.0, 20.0]),
            ("nested-shape", [188.0, 122.0, 40.0, 20.0]),
            ("clipped", [60.0, 40.0, 40.0, 20.0]),
        ] {
            for (actual, expected) in values[id]["rect"].as_array().unwrap().iter().zip(expected) {
                assert!((actual.as_f64().unwrap() - expected).abs() < 0.01, "{id}: {values}");
            }
            assert_eq!(values[id]["count"], 1);
        }
        assert_eq!(values["hidden"]["count"], 0, "{values}");
        assert_eq!(values["hidden"]["rect"], json!([0,0,0,0]));
        let [_, label_y, label_width, label_height]: [f64; 4] =
            serde_json::from_value(values["label"]["rect"].clone())?;
        assert_eq!(values["label"]["count"], 1, "{values}");
        assert!(label_width > 0.0 && label_height > 0.0, "text must be shaped: {values}");
        let range: serde_json::Value = serde_json::from_str(&page_vm.vm_mut().eval(r#"
            const text = document.getElementById('label').firstChild;
            const range = document.createRange();
            range.setStart(text, 0);
            range.setEnd(text, text.length);
            const {x, y, width, height} = range.getBoundingClientRect();
            JSON.stringify([x, y, width, height]);
        "#)?)?;
        assert_eq!(range, values["label"]["rect"], "whole SVG text selection");
        let [_, group_y, _, group_height]: [f64; 4] =
            serde_json::from_value(values["group"]["rect"].clone())?;
        let label_bottom = label_y + label_height;
        assert!(label_bottom > 144.0, "text must extend below the axis: {values}");
        assert!((group_y + group_height - label_bottom).abs() < 0.01, "group must include text: {values}");

        assert_eq!(page_vm.vm_mut().eval("document.getElementById('shape').getAttribute('fill')")?, "none", "geometry projection must not change authored paint");
        page_vm.vm_mut().eval("document.getElementById('scene').style.cssText += ';transform:translate(11px,13px) scale(2);transform-origin:0 0'; 'changed'")?;
        page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))?;
        assert_eq!(page_vm.vm_mut().eval("JSON.stringify((r=>[r.x,r.y,r.width,r.height])(document.getElementById('shape').getBoundingClientRect()))")?, "[111,151,120,60]");
        page_vm.vm_mut().eval("document.getElementById('scene').style.transform = 'matrix(2,0,0,2,11,13)'; 'changed'")?;
        page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))?;
        assert_eq!(page_vm.vm_mut().eval("JSON.stringify((r=>[r.x,r.y,r.width,r.height])(document.getElementById('shape').getBoundingClientRect()))")?, "[111,151,120,60]", "outer CSS transforms must be applied once");
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG client rects must include object geometry");
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_chart_can_size_itself_from_group_and_text_client_rects() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-measured-chart.html")?,
        );
        page_vm.vm_mut().eval(r##"
            document.head.innerHTML = `<style>
              html,body {margin:0;background:white}
              svg {display:block;font:12px "DejaVu Sans"}
              .axis {stroke:rgb(17,99,41);stroke-width:2px}
              .label {fill:rgb(89,99,110);font-size:12px}
              .hidden {display:none}
            </style>`;
            document.body.innerHTML = `<svg xmlns="http://www.w3.org/2000/svg"><g>
              <line class="axis" x1="10" y1="125" x2="240" y2="125"/>
              <line class="axis" x1="125" y1="10" x2="125" y2="240"/>
              <path fill="#40c463" d="M125 125 L125 154 L14 125 Z"/>
              <ellipse class="hidden" cx="500" cy="500" rx="5" ry="5"/>
              <text class="label" x="125" y="0" text-anchor="middle">Code review</text>
              <text class="label" x="250" y="125">Issues</text>
              <text class="label" x="125" y="255" text-anchor="middle">Pull requests</text>
              <text class="label" x="0" y="125" text-anchor="end">Commits</text>
            </g></svg>`;
            'installed'
        "##)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let result = page_vm.vm_mut().eval(r#"(() => {
            const svg=document.querySelector('svg'), g=svg.querySelector('g');
            const rect=g.getBoundingClientRect(), outer=svg.getBoundingClientRect();
            g.setAttribute('transform', `translate(${-rect.left+outer.left} ${-rect.top+outer.top})`);
            svg.setAttribute('width', Math.ceil(rect.width));
            svg.setAttribute('height', Math.ceil(rect.height));
            return JSON.stringify([rect.width,rect.height]);
        })()"#)?;
        let size: Vec<f64> = serde_json::from_str(&result)?;
        assert!(size[0] > 280.0 && size[0] < 400.0, "chart width: {result}");
        assert!(size[1] > 250.0 && size[1] < 300.0, "chart height: {result}");
        let snapshot = page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(400, 300, 1.0))?.unwrap();
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        // Text bounds give the group a fractional translation. Measure the
        // antialiased color coverage over white, without requiring axes and
        // glyphs to land on whole pixels in every font rasterizer.
        let color_coverage = |color: [u8; 3]| {
            raster.rgba.as_chunks::<4>().0.iter().map(|pixel| {
                let alpha = f64::from(255 - pixel[0]) / f64::from(255 - color[0]);
                if (1..3).all(|channel| {
                    (f64::from(pixel[channel]) - (255.0 - alpha * f64::from(255 - color[channel]))).abs() < 2.0
                }) { alpha } else { 0.0 }
            }).sum::<f64>()
        };
        assert!(color_coverage([64,196,99]) > 500.0, "measured SVG must paint the area");
        assert!(color_coverage([17,99,41]) > 400.0, "external CSS must paint both axes: {}", color_coverage([17,99,41]));
        assert!(color_coverage([89,99,110]) > 50.0, "external CSS must paint the labels");
        assert_eq!(page_vm.vm_mut().eval("document.querySelector('svg g').hasAttribute('id')")?, "false", "query identifiers must not leak into the live DOM");

        // Referenced shapes outside <defs> must still inherit from <use>,
        // rather than freezing the source element's original inherited fill.
        page_vm.vm_mut().eval(r##"document.body.innerHTML = '<svg width="80" height="40" style="fill:blue"><rect id="shared" width="20" height="20"/><use href="#shared" x="30" style="fill:red"/></svg>'; 'installed'"##)?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm.vm_mut().screenshot_layout_snapshot(moli_layout::PaintViewport::new(80,40,1.0))?.unwrap();
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: usize, y: usize| &raster.rgba[(y * raster.width as usize + x) * 4..][..4];
        assert_eq!(pixel(10,10), [0,0,255,255]);
        assert_eq!(pixel(40,10), [255,0,0,255]);
        Ok::<_, anyhow::Error>(())
    }).await.expect("SVG chart must measure and paint its group");
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_sizes_viewbox_only_svg_from_available_inline_space() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/inline-svg-auto-size.html")?,
        );
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/inline-svg-auto-size.html"
        ));
        page_vm.vm_mut().eval(&format!(
            "document.documentElement.innerHTML = {}; 'installed'",
            serde_json::to_string(fixture)?,
        ))?;
        page_vm.vm_mut().sync_live_document_style_sources();
        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(800, 600, 1.0))?
            .expect("inline SVG sizing fixture must retain a layout root");
        let geometry = page_vm.vm_mut().eval(
            "JSON.stringify(Object.fromEntries([...document.querySelectorAll('svg')].map(element => { const rect = element.getBoundingClientRect(); return [element.id, [rect.width, rect.height]]; })))",
        )?;
        let geometry: serde_json::Value = serde_json::from_str(&geometry)?;
        // Measured in Chromium 145. A viewBox supplies a ratio, not a fixed
        // 150px natural size; definite author sizes may still overflow.
        for (id, expected) in [
            ("plus", [24, 24]),
            ("padded-parent", [24, 24]),
            ("wide", [24, 12]),
            ("no-ratio", [300, 150]),
            ("width", [80, 80]),
            ("css-height", [32, 32]),
            ("margin", [20, 13]),
            ("css-ratio", [24, 12]),
            ("percent", [24, 24]),
            ("min", [40, 40]),
            ("max", [20, 20]),
            ("absolute", [64, 64]),
            ("absolute-left", [54, 54]),
            ("absolute-right", [54, 54]),
            ("absolute-insets", [44, 44]),
            ("absolute-margin", [48, 48]),
            ("shrink", [0, 0]),
            ("shrink-percent", [300, 300]),
            ("block-margin", [80, 80]),
            ("block-padding-margin", [80, 43]),
            ("block-percent-margin", [80, 80]),
            ("block-negative-margin", [120, 120]),
            ("block-auto-margin", [100, 100]),
            ("block-visible-margin", [80, 80]),
            ("float-margin", [80, 80]),
            ("block-float-margin", [80, 80]),
            ("inline-float-margin", [80, 80]),
            ("flex-margin", [80, 80]),
            ("grid-margin", [80, 80]),
        ] {
            assert_eq!(
                geometry[id],
                serde_json::json!(expected),
                "Chromium-calibrated SVG geometry mismatch for {id}: {geometry}",
            );
        }
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let index = ((y * raster.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&raster.rgba[index..index + 4]).expect("RGBA pixel")
        };
        assert_eq!(pixel(24, 24), [34, 34, 34, 255]);
        assert_eq!(pixel(14, 24), [238, 238, 238, 255]);
        assert_eq!(pixel(30, 30), [238, 238, 238, 255]);
        assert_eq!(pixel(24, 55), [255, 255, 255, 255]);
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline SVG automatic sizing fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_projects_external_svg_root_paint_like_chromium() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/inline-svg-computed-paint.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0;background:white}
#run{position:absolute;left:0;top:0;width:80px;height:40px;margin:0;padding:0;border:0;background:rgb(174,67,28);color:white}
.icon{position:absolute;left:30px;top:10px;display:block;width:20px;height:20px;fill:currentcolor}
#stroke{position:absolute;left:100px;top:10px;display:block;width:20px;height:20px;color:rgb(0,128,0);fill:none;stroke:currentcolor;stroke-width:4px;stroke-linecap:butt}
#presentation{position:absolute;left:140px;top:10px;display:block;color:rgb(51,51,51)}
</style>`;
document.body.innerHTML = `
<button id=run><svg id=run-icon class=icon fill="none" viewBox="0 0 20 20"><path d="M2 2v16l16-8z"></path></svg></button>
<svg id=stroke stroke="red" viewBox="0 0 20 20"><path d="M2 10h16"></path></svg>
<svg id=presentation width="20" height="20" fill="none" viewBox="0 0 20 20">
  <rect id=presentation-shape x="2" y="2" width="16" height="16" stroke="currentColor" stroke-width="2"></rect>
</svg>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();

        assert_eq!(
            page_vm.vm_mut().eval(
                "[getComputedStyle(document.getElementById('run-icon')).fill,getComputedStyle(document.getElementById('stroke')).stroke,getComputedStyle(document.getElementById('presentation')).fill,getComputedStyle(document.getElementById('presentation-shape')).stroke,getComputedStyle(document.getElementById('presentation-shape')).strokeWidth].join('|')",
            )?,
            "rgb(255, 255, 255)|rgb(0, 128, 0)|none|rgb(51, 51, 51)|2px",
            "presentation attributes must enter Stylo below author CSS, retain SVG unitless lengths, and inherit currentColor normally",
        );

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(170, 50, 1.0))?
            .expect("inline SVG computed-paint fixture must retain a layout root");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let index = ((y * raster.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&raster.rgba[index..index + 4]).expect("RGBA pixel")
        };

        assert_eq!(pixel(40, 20), [255, 255, 255, 255]);
        assert_eq!(pixel(15, 20), [174, 67, 28, 255]);
        assert_eq!(pixel(110, 20), [0, 128, 0, 255]);
        assert_eq!(pixel(90, 20), [255, 255, 255, 255]);
        assert_eq!(pixel(142, 20), [51, 51, 51, 255]);
        assert_eq!(
            pixel(150, 20),
            [255, 255, 255, 255],
            "fill=none must not be replaced by SVG's initial black fill"
        );

        page_vm
            .vm_mut()
            .eval("document.getElementById('presentation').setAttribute('fill','blue')")?;
        assert_eq!(
            page_vm
                .vm_mut()
                .eval("getComputedStyle(document.getElementById('presentation')).fill")?,
            "rgb(0, 0, 255)",
            "changing a presentation attribute must invalidate its computed style",
        );
        let mutated = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(170, 50, 1.0))?
            .expect("mutated SVG presentation fixture must retain a layout root");
        let mutated_raster = moli_paint::raster_snapshot(&mutated)?;
        let center = ((20 * mutated_raster.width + 150) * 4) as usize;
        assert_eq!(
            &mutated_raster.rgba[center..center + 4],
            [0, 0, 255, 255],
            "the invalidated computed fill must reach the inline SVG paint bridge"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline SVG computed-paint fixture should run");
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_clips_inline_svg_to_its_viewport_unless_overflow_is_visible() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/inline-svg-overflow.html")?,
        );
        page_vm.vm_mut().eval(
            r#"
document.head.innerHTML = `<style>
html,body{margin:0;background:white}
svg{position:absolute;top:10px;display:block}
</style>`;
document.body.innerHTML = `
<svg id=clipped width="20" height="20" style="left:10px"><rect width="40" height="40" fill="red"></rect></svg>
<svg id=visible width="20" height="20" style="left:60px;overflow:visible"><rect width="40" height="40" fill="blue"></rect></svg>`;
'installed'
"#,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(110, 60, 1.0))?
            .expect("inline SVG overflow fixture must retain a layout root");
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let index = ((y * raster.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&raster.rgba[index..index + 4]).expect("RGBA pixel")
        };

        assert_eq!(pixel(20, 20), [255, 0, 0, 255]);
        assert_eq!(
            pixel(40, 40),
            [255, 255, 255, 255],
            "the UA sheet must clip an embedded svg to its viewport"
        );
        assert_eq!(pixel(70, 20), [0, 0, 255, 255]);
        assert_eq!(
            pixel(90, 40),
            [0, 0, 255, 255],
            "author overflow:visible must still paint outside the viewport"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline SVG overflow fixture should run");
}

// Native SVG text inherits the document's computed font family and weight.
// Compare the glyph pixels with the same values authored directly on the SVG.
#[tokio::test(flavor = "current_thread")]
async fn screenshot_keeps_inherited_inline_svg_font_equal_to_an_authored_one() {
    run_page_vm_async_test(async move {
        let loader =
            crate::network::ResourceRequestClient::new(&FetchConfig::default()).expect("loader");
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/inline-svg-inherited-font.html")?,
        );
        // `"DejaVu Sans Mono", monospace` is quoted, so the computed value
        // serializes with double quotes and must survive the `style` attribute.
        page_vm.vm_mut().eval(
            r##"
document.head.innerHTML = `<style>
html,body{margin:0;background:white}
svg{position:absolute;top:0;width:90px;height:40px}
#inherited{left:0;font-family:"DejaVu Sans Mono",monospace;font-size:18px;font-weight:bold}
#authored{left:110px;font-size:18px}
</style>`;
document.body.innerHTML = `
<svg id=inherited width=90 height=40 viewBox="0 0 90 40"><rect width=90 height=40 rx=8 fill="#087a65"/><text x=8 y=26 fill="white">SVG OK</text></svg>
<svg id=authored width=90 height=40 viewBox="0 0 90 40"><rect width=90 height=40 rx=8 fill="#087a65"/><text x=8 y=26 fill="white" font-family='"DejaVu Sans Mono", monospace' font-weight=bold font-size=18>SVG OK</text></svg>`;
'installed'
"##,
        )?;
        page_vm.vm_mut().sync_live_document_style_sources();
        // Precondition: the inherited side authors no font at all, so the only
        // way it can match the second badge is by inheriting the CSS font.
        assert_eq!(
            page_vm.vm_mut().eval(
                "String(document.getElementById('inherited').hasAttribute('font-family'))",
            )?,
            "false",
        );

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(210, 50, 1.0))?
            .expect("inline SVG font fixture must retain a layout root");
        assert_eq!(
            snapshot.fragments.iter()
                .filter(|fragment| matches!(fragment, moli_layout::PaintFragment::GlyphRun(_)))
                .count(),
            2,
            "both inline SVGs must paint shaped text",
        );
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let index = ((y * raster.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&raster.rgba[index..index + 4]).expect("RGBA pixel")
        };
        // Sample only the interior of each teal rectangle: the rounded corners
        // and the page background stay outside the ROI, so every lit pixel is
        // glyph coverage rather than backdrop.
        let glyph_mask = |left: u32| -> Vec<bool> {
            (8..32)
                .flat_map(|y| (18..72).map(move |x| (x + left, y)))
                .map(|(x, y)| {
                    let [red, green, blue, alpha] = pixel(x, y);
                    alpha == 255 && red > 160 && green > 160 && blue > 160
                })
                .collect()
        };
        for left in [0, 110] {
            // (45, 37) sits below the 26px baseline and inside the rounded
            // rectangle, so it must hold the untouched badge fill: every lit
            // pixel in the ROI above is therefore glyph coverage.
            assert_eq!(pixel(left + 45, 37), [8, 122, 101, 255], "badge fill");
        }
        let inherited = glyph_mask(0);
        let authored = glyph_mask(110);
        let lit = |mask: &[bool]| mask.iter().filter(|painted| **painted).count();
        let (inherited_lit, authored_lit) = (lit(&inherited), lit(&authored));
        assert!(
            inherited_lit > 20 && authored_lit > 20,
            "both badges must paint glyphs; inherited={inherited_lit}, authored={authored_lit}",
        );
        let coverage_gap = inherited_lit.abs_diff(authored_lit);
        assert!(
            coverage_gap <= authored_lit / 50 + 2,
            "an inherited font must paint the same glyph coverage as the same \
             font authored inside the SVG; inherited={inherited_lit}, \
             authored={authored_lit}",
        );
        // Glyph outlines, not just their count, must match: the same font at the
        // same size can only land on the same pixels up to antialiasing
        // threshold flips.
        let differing = inherited
            .iter()
            .zip(&authored)
            .filter(|(left, right)| left != right)
            .count();
        assert!(
            differing <= authored_lit / 20 + 2,
            "inherited and authored glyphs must occupy the same pixels, {differing} differ",
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("inline SVG inherited-font fixture should run");
}

// The font collection caches system fonts process-wide. Give this Linux regression
// a child-only Fontconfig containing checked-in, distinguishable faces;
// neither host fonts nor other parallel tests can change the selected outlines.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn screenshot_inline_svg_variant_faces_isolate_system_fonts() -> anyhow::Result<()> {
    const CHILD: &str = "MOLI_SVG_VARIANT_RASTER_CHILD";
    const COMPLETED: &str = "svg-variant-raster-child: completed";
    if std::env::var(CHILD).as_deref() != Ok("1") {
        let directory = tempfile::tempdir()?;
        let fonts = directory.path().join("fonts");
        std::fs::create_dir(&fonts)?;
        let fixtures: [(&str, &[u8]); 6] = [
            (
                "regular.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-svg-regular.ttf"
                )),
            ),
            (
                "italic.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-svg-italic.ttf"
                )),
            ),
            (
                "condensed.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-svg-condensed.ttf"
                )),
            ),
            (
                "semibold.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-svg-semibold.ttf"
                )),
            ),
            (
                "bold.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-svg-bold.ttf"
                )),
            ),
            (
                "fallback.ttf",
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../moli-layout/tests/fixtures/moli-ahem.ttf"
                )),
            ),
        ];
        for (name, bytes) in fixtures {
            std::fs::write(fonts.join(name), bytes)?;
        }
        let xml_path = |path: &std::path::Path| {
            path.to_string_lossy()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let aliases = ["serif", "sans-serif", "monospace"]
            .map(|generic| {
                format!(
                    "<alias><family>{generic}</family><prefer>\
                <family>Moli Ahem</family></prefer></alias>"
                )
            })
            .join("");
        let config = directory.path().join("fonts.conf");
        // A distinct fallback family makes a missing root font-family
        // projection visible even when every requested SVG face is installed.
        std::fs::write(
            &config,
            format!(
                "<fontconfig><dir>{}</dir><cachedir>{}</cachedir>{aliases}</fontconfig>",
                xml_path(&fonts),
                xml_path(directory.path()),
            ),
        )?;
        let module = module_path!().split_once("::").expect("test module").1;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                &format!("{module}::screenshot_inline_svg_variant_faces_isolate_system_fonts"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("FONTCONFIG_FILE", &config)
            .env_remove("FONTCONFIG_PATH")
            .env_remove("FONTCONFIG_SYSROOT")
            .env_remove("XDG_CONFIG_HOME")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "variant raster child failed:\n{stdout}\n{stderr}"
        );
        // An incorrect --exact filter can exit successfully without a test.
        assert!(
            stdout.contains(COMPLETED),
            "variant assertions did not run:\n{stdout}"
        );
        for line in stdout
            .lines()
            .filter(|line| line.starts_with("svg-variant "))
        {
            println!("{line}");
        }
        return Ok(());
    }

    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader, Vec::new(), Url::parse("https://example.com/svg-font-variants.html")?,
        );
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/inline-svg-font-variants.html",
        ));
        page_vm.vm_mut().eval(&format!(
            "document.documentElement.innerHTML = {}; 'installed'",
            serde_json::to_string(fixture)?,
        ))?;
        page_vm.vm_mut().sync_live_document_style_sources();
        assert_eq!(
            page_vm.vm_mut().eval(
                "['lighter-inherited','bolder-inherited','bold-inherited'].map(id => { const svg = document.getElementById(id); return [getComputedStyle(svg).fontWeight, getComputedStyle(svg.querySelector('text')).fontWeight].join('/'); }).join('|')",
            )?,
            "700/400|500/700|700/700",
            "the isolated SVG parse must agree with the live document's computed weights",
        );
        let snapshot = page_vm.vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(300, 350, 1.0))?
            .expect("variant layout root");
        assert_eq!(
            snapshot.fragments.iter().filter(|fragment| matches!(fragment, moli_layout::PaintFragment::GlyphRun(_))).count(),
            15,
            "each font variant must paint its shaped glyph",
        );
        let raster = moli_paint::raster_snapshot(&snapshot)?;
        let pixel = |x: u32, y: u32| {
            let index = ((y * raster.width + x) * 4) as usize;
            <[u8; 4]>::try_from(&raster.rgba[index..index + 4]).expect("RGBA pixel")
        };
        let ink = |x, y| {
            let [r, g, b, a] = pixel(x, y);
            a == 255 && r > 200 && g > 200 && b > 200
        };
        let mask = |left: u32, top: u32| -> Vec<bool> {
            (2..58).flat_map(|y| (2..88).map(move |x| (left + x, top + y)))
                .map(|(x, y)| ink(x, y)).collect()
        };
        let lit = |mask: &[bool]| mask.iter().filter(|painted| **painted).count();
        const BADGE: [u8; 4] = [15, 118, 110, 255];
        for (variant, top, empty, painted) in [
            ("italic", 0, (12, 18), (30, 30)),
            ("condensed", 70, (30, 30), (12, 18)),
        ] {
            let inherited = mask(0, top);
            let authored = mask(100, top);
            let normal = mask(200, top);
            let normal_ink = lit(&normal);
            assert!((900..1_300).contains(&normal_ink), "{variant}: regular outline missing");
            assert!(ink(200 + empty.0, top + empty.1)
                && ink(200 + painted.0, top + painted.1), "{variant}: normal control");
            for left in [0, 100, 200] {
                assert_eq!(pixel(left + 45, top + 57), BADGE, "{variant}: badge background");
            }
            // A triangle and a half-width rectangle prove real face selection:
            // normal fallback (including synthetic normal-face scaling) cannot
            // satisfy both the outline probes and the 35%..65% coverage bound.
            for (label, left, glyph) in [
                ("inherited", 0, &inherited), ("authored", 100, &authored),
            ] {
                assert_eq!(pixel(left + empty.0, top + empty.1), BADGE,
                    "{variant}-{label}: wrong variant face; normal paints this pixel");
                assert!(ink(left + painted.0, top + painted.1),
                    "{variant}-{label}: requested outline missing");
                let coverage = lit(glyph);
                assert!(coverage * 20 >= normal_ink * 7 && coverage * 20 <= normal_ink * 13,
                    "{variant}-{label}: variant {coverage} must differ from normal {normal_ink}");
            }
            let differing = inherited.iter().zip(&authored).filter(|(a, b)| a != b).count();
            assert!(differing <= normal_ink / 50 + 2,
                "{variant}: inherited/authored glyphs differ in {differing} pixels");
            println!("svg-variant {variant}: normal={normal_ink}, inherited={}, authored={}, mismatch={differing}",
                lit(&inherited), lit(&authored));
        }
        for (variant, top, expected_weight) in [
            ("lighter", 140, 400),
            ("bolder", 210, 700),
            ("bold", 280, 700),
        ] {
            let inherited = mask(0, top);
            let authored = mask(100, top);
            let control = mask(200, top);
            let authored_ink = lit(&authored);
            assert!(authored_ink > 200 && lit(&control) > 200,
                "{variant}: reference and control must paint glyphs");
            let control_difference = authored.iter().zip(&control).filter(|(a, b)| a != b).count();
            assert!(control_difference > 100,
                "{variant}: distinct weights must select distinct outlines, {control_difference} pixels differ");
            for left in [0, 100, 200] {
                assert_eq!(pixel(left + 45, top + 57), BADGE, "{variant}: badge background");
            }
            for left in [0, 100] {
                assert!(ink(left + 12, top + 18), "{variant}: requested outline missing");
                assert_eq!(ink(left + 30, top + 18), expected_weight == 400,
                    "{variant}: expected the {expected_weight} outline");
            }
            let differing = inherited.iter().zip(&authored).filter(|(a, b)| a != b).count();
            assert!(differing <= authored_ink / 50 + 2,
                "{variant}: inherited/authored glyphs differ in {differing} pixels");
            println!("svg-variant {variant}: inherited={}, authored={authored_ink}, control={}, mismatch={differing}",
                lit(&inherited), lit(&control));
        }
        Ok::<_, anyhow::Error>(())
    }).await.expect("isolated SVG variant raster");
    println!("{COMPLETED}");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn inline_svg_template_contents_preserve_neighboring_graphics_identity() {
    run_page_vm_async_test(async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
        let mut page_vm = test_page_vm_with_loader_and_document_url(
            &loader,
            Vec::new(),
            Url::parse("https://example.com/svg-template-mapping.html")?,
        );
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/inline-svg-scene-inputs.js"
        ));
        let metadata = page_vm.vm_mut().eval(&format!(
            "{fixture}\nJSON.stringify(installSvgSceneInputs('template'))"
        ))?;
        let metadata: serde_json::Value = serde_json::from_str(&metadata)?;
        page_vm.vm_mut().sync_live_document_style_sources();

        let snapshot = page_vm
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(
                metadata["width"].as_u64().unwrap() as u32,
                metadata["height"].as_u64().unwrap() as u32,
                1.0,
            ))?
            .unwrap();

        let raster = moli_paint::raster_snapshot(&snapshot)?;
        for case in metadata["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let top = case["top"].as_u64().unwrap();
            let observed = page_vm.vm_mut().eval(&format!(
                "JSON.stringify(svgSceneInputRects({}))",
                serde_json::to_string(name)?
            ))?;
            let observed: serde_json::Value = serde_json::from_str(&observed)?;
            assert_eq!(observed["children"], 0);
            assert!(observed["content"].as_u64().unwrap() > 0);
            assert_eq!(
                observed["rects"],
                json!([[0, top, 20, 20], [40, top, 20, 20]]),
                "{name}"
            );
            for (x, color) in [(10, [255, 0, 0, 255]), (50, [0, 0, 255, 255])] {
                let offset = (((top as usize + 10) * raster.width as usize) + x) * 4;
                assert_eq!(
                    &raster.rgba[offset..offset + 4],
                    color,
                    "{name}: neighboring SVG styles must keep their identities"
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("SVG element mapping must follow serializer template traversal");
}

#[test]
fn nested_svg_resources_that_multiply_do_not_stop_the_layout() {
    run_page_vm_large_stack_async_test("nested-svg-resources", || async move {
        for (tag, attribute, options, shape) in [
            (
                "pattern",
                "fill",
                r#"width="1" height="1""#,
                r#"rect width="1{n}" height="10""#,
            ),
            (
                "mask",
                "mask",
                "",
                r#"rect width="19{n}" height="100" fill="white""#,
            ),
            (
                "marker",
                "marker-start",
                "",
                r#"path d="M0 0H1" fill="rgb(0,0,{n})""#,
            ),
            (
                "clipPath",
                "clip-path",
                "",
                r#"rect width="19{n}" height="100""#,
            ),
        ] {
            // Each level references the next ten times. The size or the paint of every
            // reference is different, so none of them can share the content of another.
            let resources = (0..16)
                .map(|level| {
                    let next = level + 1;
                    let children = (0..10)
                        .map(|child| {
                            let shape = shape.replace("{n}", &child.to_string());
                            format!(r#"<{shape} {attribute}="url(#r{next})"/>"#)
                        })
                        .collect::<String>();
                    format!(r#"<{tag} id="r{level}" {options}>{children}</{tag}>"#)
                })
                .collect::<String>();
            let [after] = lime_pixels(
                &format!(
                    r#"{resources}<path d="M100 0H200V100H100Z" {attribute}="url(#r0)"/>
                       <rect width="50" height="100" fill="lime"/>"#
                ),
                [25],
            )
            .unwrap();
            assert!(after, "the shape after the {attribute} should be painted");
        }
    });
}

#[tokio::test(flavor = "current_thread")]
async fn many_elements_can_share_svg_resources() {
    run_page_vm_async_test(async move {
        let shape = |x: usize| {
            format!(
                r#"<path d="M{x} 0h50v100h-50z" fill="url(#pattern)" mask="url(#mask)"
                         marker-start="url(#marker)" clip-path="url(#clip)"/>"#
            )
        };
        let shapes = shape(100).repeat(200) + &shape(0);
        let white = r#"<rect x=".2" width=".8" height="1" fill="white"/>"#;

        // The pattern fills a shape with lime. The other three each take a part
        // of it away: the mask from 0 to 10, a blue marker from 10 to 20 and the
        // clip path from 40 to 50.
        let painted = lime_pixels(
            &format!(
                r#"<pattern id="pattern" width="10" height="10" patternUnits="userSpaceOnUse">
                     <rect width="10" height="10" fill="lime"/><rect width="5" height="5" fill="lime"/>
                   </pattern>
                   <mask id="mask" maskContentUnits="objectBoundingBox">{white}{white}</mask>
                   <marker id="marker" markerWidth="20" markerHeight="100">
                     <rect x="10" width="10" height="100" fill="blue"/>
                   </marker>
                   <clipPath id="clip" clipPathUnits="objectBoundingBox">
                     <rect width=".8" height="1"/>
                   </clipPath>{shapes}"#
            ),
            [5, 15, 25, 45, 105, 115, 125, 145],
        )?;

        // Masked, below the marker, filled and clipped.
        let expected = [false, false, true, false];
        assert_eq!(painted[..4], expected, "the last shape");
        assert_eq!(painted[4..], expected, "the shapes before it");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .expect("many SVG elements should be able to share their resources");
}

/// Whether the pixels at these x positions in the middle row of a white page
/// are lime.
fn lime_pixels<const N: usize>(
    svg_contents: &str,
    positions: [usize; N],
) -> anyhow::Result<[bool; N]> {
    let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default())?;
    let mut page = test_page_vm_with_loader_and_document_url(
        &loader,
        Vec::new(),
        Url::parse("https://example.com/svg-resources.html")?,
    );
    page.vm_mut().set_layout_policy(LayoutPolicy::Lazy);
    page.vm_mut().eval(&format!(
        r#"document.body.style.cssText = "margin:0;background:white";
           document.body.innerHTML = `<svg width="200" height="100" style="display:block">{svg_contents}</svg>`;"#
    ))?;

    let snapshot = page
        .vm_mut()
        .screenshot_layout_snapshot(moli_layout::PaintViewport::new(200, 100, 1.0))?
        .expect("resource paint");
    let image = moli_paint::raster_snapshot(&snapshot)?;

    Ok(positions.map(|x| {
        let at = (50 * image.width as usize + x) * 4;
        image.rgba[at..at + 4] == [0, 255, 0, 255]
    }))
}
