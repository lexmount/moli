use super::realtime_opportunity::run_opportunity;
use super::*;
use moli_page_types::LayoutPolicy;
use std::time::{Duration, Instant};

fn realtime_page(loader: &crate::network::ResourceRequestClient) -> PageVm {
    let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
        loader,
        Url::parse("https://example.com/realtime-intersection").unwrap(),
    );
    page.vm_mut().set_layout_policy(LayoutPolicy::Realtime);
    page
}

async fn notify(page: &mut PageVm, loader: &crate::network::ResourceRequestClient) {
    assert!(
        page.run_exact_selected_page_task_for_test(
            PageSelectedTaskTestSelector::IntersectionObserver,
            loader,
        )
        .await
        .unwrap(),
        "IO has its own ready notification source"
    );
}

#[test]
fn realtime_io_foreign_object_is_visible_before_and_after_paint() {
    run_page_vm_large_stack_async_test("realtime-io-foreign-object-visible", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for paint_first in [false, true] {
            let mut page = realtime_page(&loader);
            page.vm_mut().eval(r#"
                document.body.style.margin = '0';
                document.body.innerHTML = `<svg width="200" height="160">
                    <foreignObject x="10" y="10" width="160" height="120" transform="translate(5 10)">
                        <div id="target" style="width:80px;height:40px;background:red"></div>
                    </foreignObject></svg>`;
            "#).unwrap();
            if paint_first {
                page.vm_mut().publish_layout_for_test().unwrap();
                assert_eq!(page.vm_mut().eval(r#"
                    const r = target.getBoundingClientRect(); JSON.stringify([r.x,r.y,r.width,r.height])
                "#).unwrap(), "[15,20,80,40]");
            }
            page.vm_mut()
                .eval(
                    r#"
                window.samples = [];
                new IntersectionObserver(([e]) => {
                    const r = e.intersectionRect;
                    samples.push([e.isIntersecting,e.intersectionRatio,r.x,r.y,r.width,r.height]);
                }).observe(target);
            "#,
                )
                .unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            notify(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
                "[[true,1,15,20,80,40]]",
                "paint first: {paint_first}"
            );
        }
    });
}

#[test]
fn realtime_io_foreign_object_clips_to_the_observers_explicit_root() {
    run_page_vm_large_stack_async_test("realtime-io-foreign-object-roots", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<div id="outer" style="width:60px;height:160px;overflow:hidden">
                <svg id="svgRoot" width="200" height="160" viewBox="0 0 100 80">
                    <foreignObject id="foreign" x="10" y="10" width="90" height="65">
                        <div id="scroller" style="width:30px;height:40px;overflow:hidden">
                            <div id="target" style="width:80px;height:40px"></div>
                        </div>
                    </foreignObject>
                </svg></div>`;
            window.samples = [[],[],[],[],[]];
            [null,scroller,outer,svgRoot,document.getElementById('foreign')].forEach((root, index) => {
                new IntersectionObserver(([e]) => {
                    samples[index].push([e.isIntersecting,e.intersectionRatio,e.boundingClientRect.width,
                        e.intersectionRect.width]);
                    if (index === 1) samples[index].at(-1).push(e.rootBounds.x,e.rootBounds.width);
                },{root,threshold:[0,.125,.25,.375,1]}).observe(target);
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(samples.map(s=>s[0]))")
                .unwrap(),
            "[[true,0.25,160,40],[true,0.375,160,60,20,60],[true,0.25,160,40],[true,0.375,160,60],[true,0.375,160,60]]"
        );

        page.vm_mut().eval("scroller.style.width='10px'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(samples.map(s=>s[1]))")
                .unwrap(),
            "[[true,0.125,160,20],[true,0.125,160,20,20,20],[true,0.125,160,20],[true,0.125,160,20],[true,0.125,160,20]]"
        );
    });
}

#[test]
fn realtime_io_foreign_object_respects_the_svg_viewport_clips() {
    run_page_vm_large_stack_async_test("realtime-io-svg-viewports", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg id="outer" width="140" height="100" overflow="hidden">
                <svg id="nested" x="30" y="5" width="50" height="90" overflow="hidden">
                    <foreignObject id="embedded" x="10" y="10" width="30" height="70" overflow="hidden">
                        <div id="target" style="width:80px;height:40px"></div>
                    </foreignObject>
                </svg></svg>`;
            window.samples = [];
            new IntersectionObserver(([e]) => samples.push([e.boundingClientRect.width,
                e.intersectionRect.width,e.intersectionRatio]),{threshold:[0,.25,.375,.5,1]}).observe(target);
        "#).unwrap();
        for mutation in [
            "",
            "embedded.style.overflow='visible'",
            "nested.style.overflow='visible';outer.setAttribute('width','60')",
            "outer.style.overflow='visible'",
        ] {
            page.vm_mut().eval(mutation).unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            notify(&mut page, &loader).await;
        }
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[80,30,0.375],[80,40,0.5],[80,20,0.25],[80,80,1]]"
        );
    });
}

#[test]
fn realtime_io_foreign_object_scroll_margin_uses_inner_css_pixels() {
    run_page_vm_large_stack_async_test("realtime-io-foreign-object-margin", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML = `<svg width="320" height="240" viewBox="0 0 160 120">
                <foreignObject x="10" y="10" width="130" height="100">
                    <div id="scroller" style="position:relative;width:25px;height:40px;overflow:hidden">
                        <div id="target" style="position:absolute;left:30px;top:0;width:60px;height:30px"></div>
                    </div>
                </foreignObject></svg>`;
            window.samples = [];
            [{}, {scrollMargin:'10px'}, {root:scroller,scrollMargin:'10px'}].forEach((options, index) => {
                new IntersectionObserver(([e]) => {
                    samples[index] = [e.isIntersecting,e.boundingClientRect.width,e.intersectionRect.width];
                },options).observe(target);
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[false,120,0],[true,120,10],[true,120,10]]"
        );
    });
}

#[test]
fn realtime_io_foreign_object_applies_svg_ancestor_clip_paths() {
    run_page_vm_large_stack_async_test("realtime-io-svg-clip-path", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg width="200" height="160">
                <defs><clipPath id="half"><rect id="clipRect" width="40" height="40"/></clipPath></defs>
                <g clip-path="url(#half)"><foreignObject width="80" height="40">
                    <div id="inside" style="width:80px;height:40px">
                        <div id="target" style="width:80px;height:40px;background:red"></div>
                    </div>
                </foreignObject></g></svg>`;
            window.samples = [[],[]];
            [null,inside].forEach((root, index) => {
                new IntersectionObserver(([e]) => {
                    samples[index].push([e.isIntersecting,e.boundingClientRect.width,
                        e.intersectionRect.width,e.intersectionRatio]);
                },{root,threshold:[0,.25,.5,1]}).observe(target);
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[[true,80,40,0.5]],[[true,80,80,1]]]"
        );

        page.vm_mut()
            .eval("clipRect.setAttribute('width','20')")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[[true,80,40,0.5],[true,80,20,0.25]],[[true,80,80,1]]]"
        );
    });
}

#[test]
fn realtime_io_foreign_object_maps_compound_clips_and_stops_at_svg_root() {
    run_page_vm_large_stack_async_test("realtime-io-svg-clip-path-spaces", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.style.margin = '0';
            document.body.innerHTML = `<svg id="svgRoot" width="200" height="160" viewBox="0 0 100 80"
                clip-path="url(#outer)">
                <defs>
                    <clipPath id="outer"><rect width="35" height="50"/></clipPath>
                    <clipPath id="group" clipPathUnits="objectBoundingBox">
                        <rect x=".125" width=".25" height="1"/>
                        <rect x=".375" width=".25" height="1"/>
                    </clipPath>
                </defs>
                <g transform="translate(5 4)" clip-path="url(#group)">
                    <foreignObject width="80" height="40">
                        <div id="target" style="width:80px;height:40px"></div>
                    </foreignObject>
                </g></svg>`;
            window.samples = [];
            [null,svgRoot].forEach((root, index) => {
                new IntersectionObserver(([e]) => {
                    samples[index] = [e.boundingClientRect.x,e.boundingClientRect.width,e.intersectionRect.x,
                        e.intersectionRect.width,e.intersectionRatio];
                },{root}).observe(target);
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[10,160,30,40,0.25],[10,160,30,80,0.5]]"
        );
    });
}

#[test]
fn realtime_io_foreign_object_shares_its_clip_path_with_paint_and_hit_testing() {
    run_page_vm_large_stack_async_test("realtime-io-foreign-object-own-clip", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.style.cssText = 'margin:0;background:white';
            document.body.innerHTML = `<svg width="200" height="160" viewBox="0 0 100 80">
                <defs><clipPath id="clip"><rect width="40" height="40"/></clipPath></defs>
                <foreignObject id="frame" x="10" y="12" width="80" height="40" transform="translate(5 4)"
                    clip-path="url(#clip)">
                    <div id="target" style="width:80px;height:40px;background:red"></div>
                </foreignObject></svg>`;
            window.samples = [];
            [null,document.getElementById('frame')].forEach((root, index) => {
                new IntersectionObserver(([e]) => {
                    const r = e.intersectionRect;
                    samples[index] = [r.x,r.y,r.width,r.height,e.intersectionRatio];
                },{root}).observe(target);
            });
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(samples)").unwrap(),
            "[[30,32,60,56,0.2625],[30,32,160,80,1]]"
        );
        assert_eq!(page.vm_mut().eval(r#"
            JSON.stringify([[45,45],[105,45],[45,100]].map(([x,y])=>document.elementFromPoint(x,y)===target))
        "#).unwrap(), "[true,false,false]");

        let snapshot = page
            .vm_mut()
            .screenshot_layout_snapshot(moli_layout::PaintViewport::new(220, 160, 1.0))
            .unwrap()
            .unwrap();
        let raster = moli_paint::raster_snapshot(&snapshot).unwrap();
        let pixel =
            |x: usize, y: usize| raster.rgba.as_chunks::<4>().0[y * raster.width as usize + x];
        assert_eq!(pixel(45, 45), [255, 0, 0, 255]);
        assert_eq!(pixel(105, 45), [255, 255, 255, 255]);
        assert_eq!(pixel(45, 100), [255, 255, 255, 255]);
    });
}

#[test]
fn realtime_io_css_clip_respects_root_boundary_and_scroll_margin() {
    run_page_vm_large_stack_async_test("realtime-io-css-clip", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        page.vm_mut()
            .eval(
                r#"
                document.body.innerHTML = `<style>
                #outer, #own-root, #scroller, #non-scroller {
                    position: absolute; top: 10px; width: 100px; height: 100px;
                }
                #outer { left: 20px; clip: rect(0, 30px, 100px, 0) }
                #root { position: relative; width: 100px; height: 100px }
                #own-root { left: 180px; clip: rect(0, 20px, 100px, 0) }
                #scroller { left: 20px; top: 140px; width: 60px; overflow: hidden }
                #non-scroller { left: 180px; top: 140px; width: 60px; overflow: clip }
                .target { position: absolute; left: 40px; top: 15px; width: 20px; height: 20px }
                #scroller .target, #non-scroller .target { left: 70px }
                </style>
                <div id=outer><div id=root><div id=target class=target></div></div></div>
                <div id=own-root><div id=own-target class=target></div></div>
                <div id=scroller><div id=scroll-target class=target></div></div>
                <div id=non-scroller><div id=non-scroll-target class=target></div></div>`;
                const byId = id => document.getElementById(id);
                const withMargin = {scrollMargin: '100px'};
                window.results = [];
                [
                    ['target', {root: byId('root')}],
                    ['own-target', {root: byId('own-root')}],
                    ['own-target', withMargin],
                    ['scroll-target', withMargin],
                    ['non-scroll-target', withMargin],
                    ['non-scroll-target', {...withMargin, root: byId('non-scroller')}],
                    ['scroll-target', {...withMargin, root: byId('scroller')}],
                ].forEach(([id, options], index) => {
                    const observer = new IntersectionObserver(([entry]) => {
                        results[index] = [entry.intersectionRatio, entry.isIntersecting];
                        if (options.root === byId('scroller')) results[index].push(entry.rootBounds.width);
                        observer.disconnect();
                    }, options);
                    observer.observe(byId(id));
                });"#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(results)").unwrap(),
            "[[1,true],[1,true],[0,false],[1,true],[0,false],[0,false],[1,true,60]]"
        );
    });
}

#[test]
fn realtime_io_composes_the_child_viewport_and_the_parent_clip() {
    run_page_vm_large_stack_async_test("realtime-io-frame-clip", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML = `<div style="position:absolute;left:40px;top:20px;
                 width:70px;height:60px;overflow:hidden">
              <iframe id=frame style="width:100px;height:100px;display:block;border:0;
                 transform:translateX(20px)"></iframe></div>`;
        "#,
            )
            .unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut().eval(r#"
            const doc = frame.contentDocument;
            doc.body.innerHTML = '<div id=target style="position:absolute;left:40px;top:5px;width:40px;height:10px"></div>';
            window.entries = [];
            window.observer = new IntersectionObserver(([entry]) => entries.push([
                entry.boundingClientRect.left, entry.intersectionRect.width, entry.intersectionRatio,
                entry.isIntersecting, entry.rootBounds.width === document.documentElement.clientWidth
            ]), {threshold:[0,0.2]});
            observer.observe(doc.getElementById('target'));
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(entries)").unwrap(),
            "[[40,10,0.25,true,true]]"
        );
        page.vm_mut()
            .eval("frame.style.transform='translateX(90px)'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(entries)").unwrap(),
            "[[40,10,0.25,true,true],[40,0,0,false,true]]"
        );
    });
}

fn install_clipped_frame(page: &mut PageVm, style: &str) {
    page.vm_mut()
        .eval(&format!(
            r#"document.body.innerHTML = `<div style="position:absolute;left:40px;top:20px;
                width:100px;height:100px;overflow:hidden">
                <iframe id=frame style="display:block;width:100px;height:100px;border:0;
                    transform-origin:0 0;{style}"></iframe></div>`;"#
        ))
        .unwrap();
    materialize_child_realm_through_page_turn_for_test(page, "frame").unwrap();
}

fn observe_frame_targets(page: &mut PageVm, target_document: &str) {
    page.vm_mut()
        .eval(&format!(
            r#"
            window.entries = {{}};
            const rect = r => [r.x, r.y, r.width, r.height].map(n => +n.toFixed(3));
            window.observer = new IntersectionObserver(records => {{
                for (const e of records) {{
                    entries[e.target.id] = [e.isIntersecting, +e.intersectionRatio.toFixed(3),
                        rect(e.boundingClientRect), rect(e.intersectionRect)];
                }}
            }});
            for (const target of {target_document}.querySelectorAll('div[id]')) observer.observe(target);
            "#
        ))
        .unwrap();
}

#[test]
fn realtime_io_clips_a_rotated_iframe_in_the_parent_viewport() {
    run_page_vm_large_stack_async_test("realtime-io-rotated-frame", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        install_clipped_frame(&mut page, "transform:rotate(45deg)");
        page.vm_mut()
            .eval(
                r#"frame.contentDocument.body.innerHTML = `
                    <div id=outside style="position:absolute;left:10px;top:50px;width:10px;height:10px"></div>
                    <div id=inside style="position:absolute;left:50px;top:10px;width:10px;height:10px"></div>
                    <div id=partial style="position:absolute;left:25px;top:35px;width:20px;height:20px"></div>`;"#,
            )
            .unwrap();
        observe_frame_targets(&mut page, "frame.contentDocument");
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([entries.outside, entries.inside, entries.partial])")
                .unwrap(),
            "[[false,0,[10,50,10,10],[0,0,0,0]],[true,1,[50,10,10,10],[45,5,20,20]],[true,1,[25,35,20,20],[30,25,25,25]]]"
        );

        page.vm_mut().eval("frame.style.transform='none'").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(entries.outside)")
                .unwrap(),
            "[true,1,[10,50,10,10],[10,50,10,10]]"
        );
    });
}

#[test]
fn realtime_io_clips_a_skewed_iframe_before_mapping_the_intersection_back() {
    run_page_vm_large_stack_async_test("realtime-io-skewed-frame", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        // An exact unit shear maps an x coordinate to x + y.
        install_clipped_frame(&mut page, "transform:matrix(1,0,1,1,0,0)");
        page.vm_mut()
            .eval(
                r#"frame.contentDocument.body.innerHTML = `
                    <div id=outside style="position:absolute;left:80px;top:35px;width:10px;height:10px"></div>
                    <div id=partial style="position:absolute;left:70px;top:20px;width:20px;height:20px"></div>
                    <div id=edge style="position:absolute;left:70px;top:30px;width:10px;height:10px"></div>
                    <div id=point style="position:absolute;left:20px;top:20px;width:0;height:0"></div>`;"#,
            )
            .unwrap();
        observe_frame_targets(&mut page, "frame.contentDocument");
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([entries.outside, entries.partial, entries.edge, entries.point])")
                .unwrap(),
            "[[false,0,[80,35,10,10],[0,0,0,0]],[true,1,[70,20,20,20],[50,20,30,20]],[true,1,[70,30,10,10],[60,30,10,10]],[true,1,[20,20,0,0],[20,20,0,0]]]"
        );
    });
}

#[test]
fn realtime_io_uses_css_pixels_across_a_fractional_iframe() {
    run_page_vm_large_stack_async_test("realtime-io-fractional-frame", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        install_clipped_frame(
            &mut page,
            "width:23.625px;height:21.625px;transform:scale(2)",
        );
        page.vm_mut().eval(r#"
            frame.parentElement.style.width='32px';
            frame.contentDocument.body.innerHTML='<div id=partial style="position:absolute;left:14px;top:7px;width:4px;height:4px"></div>';
        "#).unwrap();
        observe_frame_targets(&mut page, "frame.contentDocument");
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        // The parent clips at child x=16. The viewport rounds to 24px,
        // while the visible two CSS pixels still cover half the target.
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([frame.contentWindow.innerWidth,entries.partial])")
                .unwrap(),
            "[24,[true,0.5,[14,7,4,4],[14,7,2,4]]]"
        );
    });
}

#[test]
fn realtime_io_clips_at_both_transformed_frame_boundaries_and_tracks_scroll() {
    run_page_vm_large_stack_async_test("realtime-io-nested-frame-clip", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        install_clipped_frame(&mut page, "transform:matrix(2,0,0,1,-20,5)");
        page.vm_mut()
            .eval(
                r#"
            const outer = frame.contentDocument;
            outer.body.innerHTML = `<div id=scrollport style="position:absolute;left:10px;top:10px;
                    width:60px;height:60px;overflow:hidden">
                <iframe id=leaf style="display:block;width:80px;height:80px;border:0;
                    transform-origin:0 0;transform:matrix(1,0,1,1,0,0)"></iframe>
                <div style="width:180px;height:1px"></div></div>`;
            window.scrollport = outer.getElementById('scrollport');
            window.leaf = outer.getElementById('leaf');
            void leaf.contentWindow.Function;
        "#,
            )
            .unwrap();
        run_expected_pending_child_realm_materialization_turn(&mut page, "nested frame").unwrap();
        page.vm_mut().eval(r#"
            leaf.contentDocument.body.innerHTML = `
                <div id=partial style="position:absolute;left:25px;top:15px;width:20px;height:20px"></div>
                <div id=outside style="position:absolute;left:40px;top:25px;width:10px;height:10px"></div>`;
        "#).unwrap();
        observe_frame_targets(&mut page, "leaf.contentDocument");
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([entries.partial, entries.outside])")
                .unwrap(),
            "[[true,1,[25,15,20,20],[5,15,30,20]],[false,0,[40,25,10,10],[0,0,0,0]]]"
        );

        assert_eq!(
            page.vm_mut()
                .eval("scrollport.scrollLeft = 20; String(scrollport.scrollLeft)")
                .unwrap(),
            "20"
        );
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify(entries.outside)")
                .unwrap(),
            "[true,1,[40,25,10,10],[30,25,15,10]]"
        );

        page.vm_mut()
            .eval("frame.style.transform = 'matrix(2,0,0,1,80,5)'")
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([entries.partial[0], entries.outside[0]])")
                .unwrap(),
            "[false,false]"
        );
    });
}

#[test]
fn realtime_io_keeps_the_child_viewport_boundary_and_inclusive_edges() {
    run_page_vm_large_stack_async_test("realtime-io-child-viewport-clip", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        install_clipped_frame(&mut page, "width:80px;transform:translateX(-20px)");
        page.vm_mut()
            .eval(
                r#"frame.contentDocument.body.innerHTML = `
                    <div id=partial style="position:absolute;left:77px;top:5px;width:10px;height:10px"></div>
                    <div id=edge style="position:absolute;left:80px;top:20px;width:10px;height:10px"></div>
                    <div id=outside style="position:absolute;left:82px;top:35px;width:10px;height:10px"></div>`;"#,
            )
            .unwrap();
        observe_frame_targets(&mut page, "frame.contentDocument");
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([entries.partial, entries.edge, entries.outside])")
                .unwrap(),
            "[[true,0.3,[77,5,10,10],[77,5,3,10]],[true,0,[80,20,10,10],[80,20,0,10]],[false,0,[82,35,10,10],[0,0,0,0]]]"
        );
    });
}

#[test]
fn realtime_io_delay_resumes_at_the_earliest_due_sample_without_polling() {
    run_page_vm_large_stack_async_test("realtime-io-delay", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let clock = |now| host.borrow().set_realtime_opportunity_clock_for_test(now);
        clock(Instant::now());
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=target style="position:fixed;left:-200px;width:100px;height:20px"></div>';
            window.events=[];
            window.short=new IntersectionObserver(([entry])=>events.push('short:'+entry.isIntersecting),{delay:80});
            window.long=new IntersectionObserver(([entry])=>events.push('long:'+entry.isIntersecting),{delay:120});
            short.observe(target);long.observe(target);
        "#).unwrap();
        let initial = page.next_rendering_opportunity_deadline_for_test().unwrap();
        clock(initial);
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "short:false|long:false"
        );

        clock(initial + Duration::from_millis(20));
        page.vm_mut().eval("target.style.left='0px'").unwrap();
        let early = page.next_rendering_opportunity_deadline_for_test().unwrap();
        let short_due = initial + Duration::from_millis(80);
        let long_due = initial + Duration::from_millis(120);
        assert!(early < short_due);
        clock(early);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("String(short.takeRecords().length+long.takeRecords().length)")
                .unwrap(),
            "0",
            "the early frame must not queue records before either delay expires",
        );
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(short_due)
        );
        let builds = page.vm().layout_pass_observability_for_test().1;

        clock(early);
        page.vm_mut()
            .eval("window.rafCalls=0;requestAnimationFrame(()=>++rafCalls)")
            .unwrap();
        let animation_tick = page.next_rendering_opportunity_deadline_for_test().unwrap();
        assert!(animation_tick < short_due, "an IO wait must not stall rAF");
        clock(animation_tick);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("String(rafCalls)").unwrap(), "1");
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(short_due)
        );

        page.admit_rendering_opportunity_at_for_test(short_due - Duration::from_nanos(1));
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate
            )
            .is_none()
        );
        clock(short_due);
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "short:false|long:false|short:true"
        );
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(long_due)
        );

        clock(long_due);
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "short:false|long:false|short:true|long:true"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_io_delay_cancellation_keeps_sampled_records_and_resets_registration_time() {
    run_page_vm_large_stack_async_test("realtime-io-delay-cancel", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        for cancel in ["io.unobserve(target)", "io.disconnect()"] {
            let mut page = realtime_page(&loader);
            run_opportunity(&mut page, &loader).await.unwrap();
            let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
            let clock = |now| host.borrow().set_realtime_opportunity_clock_for_test(now);
            clock(Instant::now());
            page.vm_mut().eval(r#"
                document.body.innerHTML='<div id=target style="position:fixed;left:-200px;width:100px;height:20px"></div><div id=fresh style="width:40px;height:20px"></div>';
                window.events=[];
                window.io=new IntersectionObserver(entries=>{
                    for(const entry of entries) events.push(entry.target.id+':'+entry.isIntersecting);
                },{delay:160});
                io.observe(target);
            "#).unwrap();
            let initial = page.next_rendering_opportunity_deadline_for_test().unwrap();
            clock(initial);
            run_opportunity(&mut page, &loader).await.unwrap();
            notify(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "target:false"
            );

            clock(initial + Duration::from_millis(20));
            page.vm_mut()
                .eval("target.style.left='0px';io.observe(fresh)")
                .unwrap();
            let early = page.next_rendering_opportunity_deadline_for_test().unwrap();
            let due = initial + Duration::from_millis(160);
            assert!(early < due);
            clock(early);
            run_opportunity(&mut page, &loader).await.unwrap();
            assert_eq!(
                page.next_rendering_opportunity_deadline_for_test(),
                Some(due)
            );

            page.vm_mut().eval(cancel).unwrap();
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
            notify(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "target:false|fresh:true"
            );

            page.vm_mut()
                .eval("io.disconnect();io.observe(target)")
                .unwrap();
            let observed_again = page.next_rendering_opportunity_deadline_for_test().unwrap();
            assert!(observed_again < due);
            clock(observed_again);
            run_opportunity(&mut page, &loader).await.unwrap();
            notify(&mut page, &loader).await;
            assert_eq!(
                page.vm_mut().eval("events.join('|')").unwrap(),
                "target:false|fresh:true|target:true"
            );
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
        }
    });
}

#[test]
fn realtime_io_delay_retires_the_observers_deadline_with_its_child_realm() {
    run_page_vm_large_stack_async_test("realtime-io-delay-retirement", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=target style="position:fixed;left:-200px;width:100px;height:20px"></div><iframe id=frame></iframe>';
            window.events=[];
        "#).unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let clock = |now| host.borrow().set_realtime_opportunity_clock_for_test(now);
        clock(Instant::now());
        page.vm_mut()
            .eval(
                r#"
            window.io=new frame.contentWindow.IntersectionObserver(
                ([entry])=>events.push('child:'+entry.isIntersecting),{delay:160});
            io.observe(target);
        "#,
            )
            .unwrap();
        let first = page.next_rendering_opportunity_deadline_for_test().unwrap();
        clock(first);
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "child:false"
        );

        clock(first + Duration::from_millis(20));
        page.vm_mut().eval("target.style.left='0px'").unwrap();
        let before_due = page.next_rendering_opportunity_deadline_for_test().unwrap();
        clock(before_due);
        run_opportunity(&mut page, &loader).await.unwrap();
        let old_deadline = first + Duration::from_millis(160);
        assert_eq!(
            page.next_rendering_opportunity_deadline_for_test(),
            Some(old_deadline)
        );
        page.vm_mut().eval(r#"
            frame.remove();
            window.rootObserver=new IntersectionObserver(([entry])=>events.push('root:'+entry.isIntersecting));
            rootObserver.observe(target);
        "#).unwrap();
        let root_tick = page.next_rendering_opportunity_deadline_for_test().unwrap();
        assert!(root_tick < old_deadline);
        clock(root_tick);
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "child:false|root:true"
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        page.admit_rendering_opportunity_at_for_test(old_deadline);
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate
            )
            .is_none()
        );
    });
}

#[test]
fn realtime_io_samples_after_raf_ro_and_notifies_in_a_separate_task() {
    run_page_vm_large_stack_async_test("realtime-io-stages", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
            window.events=[];
            window.io=new IntersectionObserver(entries=>events.push('io:'+entries[0].boundingClientRect.width));
            io.observe(target);
            window.ro=new ResizeObserver(()=>{events.push('ro');target.style.width='240px';ro.disconnect()});
            ro.observe(target);
            requestAnimationFrame(()=>{events.push('raf');Promise.resolve().then(()=>events.push('microtask'))});
        "#).unwrap();
        assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "");
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "raf|microtask|ro"
        );
        let builds = page.vm().layout_pass_observability_for_test().1;
        // Delivery is of the sampled record; it must not silently resample.
        page.vm_mut().eval("target.style.width='360px'").unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "raf|microtask|ro|io:240"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::IntersectionObserver
            )
            .is_none()
        );
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
        assert!(page.vm().next_timeout_deadline().is_none());
        assert_eq!(
            page.vm()
                .layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );
    });
}

#[test]
fn realtime_io_take_records_consumes_samples_without_layout_or_delivery() {
    run_page_vm_large_stack_async_test("realtime-io-records", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
            window.events=[];window.io=new IntersectionObserver(()=>events.push('io'));io.observe(target);
        "#).unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("String(io.takeRecords().length)")
                .unwrap(),
            "0"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(
            page.vm_mut()
                .eval("String(io.takeRecords().length)")
                .unwrap(),
            "1"
        );
        notify(&mut page, &loader).await;
        assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "");
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_io_observe_after_clean_frame_and_scroll_progress_without_capture() {
    run_page_vm_large_stack_async_test("realtime-io-scroll", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=scroller style="width:200px;height:100px;overflow:auto"><div style="height:300px"></div><div id=sentinel style="height:20px"></div></div>';
            window.events=[];
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let builds = page.vm().layout_pass_observability_for_test().1;
        page.vm_mut().eval("window.io=new IntersectionObserver(entries=>events.push(entries[0].isIntersecting),{root:scroller});io.observe(sentinel)").unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "false");
        page.vm_mut().eval("scroller.scrollTop=240").unwrap();
        // A scroll event may precede the due frame in the RenderingUpdate FIFO.
        while page
            .run_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::RenderingUpdate,
                &loader,
            )
            .await
            .unwrap()
        {}
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "false|true"
        );
        assert_eq!(page.vm().layout_pass_observability_for_test().1, builds);
        assert!(
            page.next_rendering_opportunity_deadline_for_test()
                .is_none()
        );
    });
}

#[test]
fn realtime_io_later_observer_records_remain_accessible_during_notification() {
    run_page_vm_large_stack_async_test("realtime-io-reentry", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut()
            .eval(
                r#"
            document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
            window.events=[];
            window.first=new IntersectionObserver(()=>{
                events.push('first:'+second.takeRecords().length);
                Promise.resolve().then(()=>events.push('microtask'));
            });
            window.second=new IntersectionObserver(()=>events.push('second'));
            first.observe(target);second.observe(target);
        "#,
            )
            .unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "first:1|microtask"
        );
        assert!(
            page.claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::IntersectionObserver
            )
            .is_none()
        );
    });
}

#[test]
fn realtime_io_cancellation_preserves_queued_records_but_stops_future_samples() {
    run_page_vm_large_stack_async_test("realtime-io-cancel", || async move {
        for cancel in ["io.unobserve(target)", "io.disconnect()"] {
            let loader =
                crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
            let mut page = realtime_page(&loader);
            page.vm_mut().eval(r#"
                document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
                window.events=[];window.io=new IntersectionObserver(entries=>events.push(entries.length));io.observe(target);
            "#).unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            page.vm_mut().eval(cancel).unwrap();
            notify(&mut page, &loader).await;
            assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "1");
            page.vm_mut().eval("target.remove()").unwrap();
            run_opportunity(&mut page, &loader).await.unwrap();
            assert!(
                page.claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::IntersectionObserver
                )
                .is_none()
            );
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
        }
    });
}

#[test]
fn realtime_io_separates_observer_target_and_callback_owners_and_retires_children() {
    run_page_vm_large_stack_async_test("realtime-io-owners", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval("document.body.innerHTML='<div id=target style=width:100px;height:20px></div><iframe id=frame></iframe>';window.events=[]").unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut().eval(r#"
            window.child=frame.contentWindow;
            child.document.body.innerHTML='<div id=childTarget style="width:80px;height:20px"></div>';
            window.rootIO=new IntersectionObserver(child.Function('entries',
                "parent.events.push('root:'+entries[0].boundingClientRect.width+':'+(window===parent.child));Promise.resolve().then(()=>parent.events.push('microtask'))"));
            rootIO.observe(child.document.getElementById('childTarget'));
            window.childIO=new child.IntersectionObserver(entries=>events.push('child:'+entries[0].boundingClientRect.width));
            childIO.observe(target);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "root:80:true|microtask"
        );
        // Removing the child retires the still-queued child-owned notification,
        // even though its observed node and callback both belong to the root.
        page.vm_mut().eval("frame.remove()").unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("events.join('|')").unwrap(),
            "root:80:true|microtask"
        );
    });
}

#[test]
fn realtime_io_claimed_notification_cannot_consume_replacement_document_work() {
    run_page_vm_large_stack_async_test("realtime-io-rewrite", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
            window.events=[];window.io=new IntersectionObserver(()=>events.push('old'));io.observe(target);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        let old = page
            .claim_exact_selected_page_task_for_test(
                PageSelectedTaskTestSelector::IntersectionObserver,
            )
            .unwrap();
        page.vm_mut().eval(r#"
            io.disconnect();io.takeRecords();
            document.open();document.write('<body><div id=newTarget style="width:120px;height:20px"></div></body>');document.close();
            window.newIO=new IntersectionObserver(()=>events.push('new'));newIO.observe(newTarget);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        page.run_claimed_selected_page_task_for_test(old, &loader)
            .await
            .unwrap();
        assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "");
        notify(&mut page, &loader).await;
        assert_eq!(page.vm_mut().eval("events.join('|')").unwrap(), "new");
    });
}

#[test]
fn legacy_io_modes_notify_after_the_rendering_update_without_realtime_frames() {
    run_page_vm_large_stack_async_test("legacy-io-isolation", || async move {
        for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
            let loader =
                crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
            let (mut page, _, _) = page_vm_with_bound_task_sources_and_owner_wake(
                &loader,
                Url::parse("https://example.com/legacy-intersection").unwrap(),
            );
            page.vm_mut().set_layout_policy(policy);
            page.vm_mut()
                .eval(
                    r#"
                document.body.innerHTML='<div id=target style="width:100px;height:20px"></div>';
                window.calls=0;window.io=new IntersectionObserver(()=>calls++);io.observe(target);
            "#,
                )
                .unwrap();
            assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "0");
            finish_initial_document_reveals_for_rendering_test(&mut page, &loader)
                .await
                .unwrap();
            assert!(page.vm().next_timeout_deadline().is_none());
            super::realtime_opportunity::run_opportunity(&mut page, &loader)
                .await
                .unwrap();
            assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "0");
            let delivery = page
                .claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::RenderingUpdate,
                )
                .expect("observer delivery on the non-realtime rendering source");
            assert_eq!(
                delivery.rendering_update_owner_and_kind().unwrap().1,
                RendererPageRenderingUpdateTaskKind::IntersectionObserverDelivery
            );
            page.run_claimed_selected_page_task_for_test(delivery, &loader)
                .await
                .unwrap();
            assert_eq!(page.vm_mut().eval("String(calls)").unwrap(), "1");
            assert!(
                page.claim_exact_selected_page_task_for_test(
                    PageSelectedTaskTestSelector::IntersectionObserver
                )
                .is_none()
            );
            assert!(
                page.next_rendering_opportunity_deadline_for_test()
                    .is_none()
            );
            if policy == LayoutPolicy::Mock {
                assert_eq!(page.vm().layout_pass_observability_for_test().1, 0);
            }
        }
    });
}

#[test]
fn realtime_io_projects_entries_in_callback_realm_not_observer_realm() {
    run_page_vm_large_stack_async_test("realtime-io-argument-realm", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(
            "document.body.innerHTML='<div id=target style=width:100px;height:20px></div><iframe id=frame></iframe>';window.rows=[]"
        ).unwrap();
        materialize_child_realm_through_page_turn_for_test(&mut page, "frame").unwrap();
        page.vm_mut().eval(r#"
            window.child=frame.contentWindow;
            window.rootIO=new IntersectionObserver(child.Function('entries','observer', `
                const entry=entries[0];
                parent.rows.push({
                    callbackRealm:window===parent.child,
                    observerRealm:Object.getPrototypeOf(observer)===parent.IntersectionObserver.prototype,
                    receiver:this===observer&&observer===parent.rootIO,
                    arrayRealm:Object.getPrototypeOf(entries)===Array.prototype,
                    entryRealm:Object.getPrototypeOf(entry)===IntersectionObserverEntry.prototype,
                    rectRealm:[entry.boundingClientRect,entry.intersectionRect,entry.rootBounds].every(
                        rect=>rect!==null&&DOMRectReadOnly.prototype.isPrototypeOf(rect)),
                    target:entry.target===parent.document.getElementById('target'),
                    count:entries.length,argc:arguments.length,width:entry.boundingClientRect.width
                });
            `));
            rootIO.observe(target);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        assert_eq!(page.vm_mut().eval("JSON.stringify(rows)").unwrap(), "[]");
        let builds = page.vm().layout_pass_observability_for_test().1;
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(rows)").unwrap(),
            r#"[{"callbackRealm":true,"observerRealm":true,"receiver":true,"arrayRealm":true,"entryRealm":true,"rectRealm":true,"target":true,"count":1,"argc":2,"width":100}]"#,
            "observer ownership and callback argument conversion use their distinct Realms"
        );
        assert_eq!(
            page.vm().layout_pass_observability_for_test().1,
            builds,
            "delivery projects owned records without another geometry pass"
        );
    });
}

#[test]
fn realtime_intersection_observer_samples_an_advancing_animation_without_raf() {
    run_page_vm_large_stack_async_test("realtime-animated-intersection", || async move {
        let loader = crate::network::ResourceRequestClient::new(&FetchConfig::default()).unwrap();
        let mut page = realtime_page(&loader);
        page.vm_mut().eval(r#"
            document.body.innerHTML = '<div id=target style="position:fixed;left:-200px;top:0;width:20px;height:20px"></div>';
            window.intersections = [];
            window.observer = new IntersectionObserver(([entry]) => intersections.push(entry.isIntersecting));
            observer.observe(target);
        "#).unwrap();
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut().eval("JSON.stringify(intersections)").unwrap(),
            "[false]"
        );

        let host = page.vm().context_host_weak_for_test().upgrade().unwrap();
        let start = Instant::now();
        host.borrow().set_realtime_opportunity_clock_for_test(start);
        {
            let _sample = page.vm().enter_animation_task_time(true);
            page.vm_mut()
                .eval(
                    r#"
                window.animation = target.animate({left: ['-200px', '0px', '-200px']}, 1000);
                animation.startTime = document.timeline.currentTime;
            "#,
                )
                .unwrap();
        }
        run_opportunity(&mut page, &loader).await.unwrap();
        host.borrow()
            .set_realtime_opportunity_clock_for_test(start + Duration::from_millis(500));
        run_opportunity(&mut page, &loader).await.unwrap();
        notify(&mut page, &loader).await;
        assert_eq!(
            page.vm_mut()
                .eval("JSON.stringify([animation.playState, intersections])")
                .unwrap(),
            r#"["running",[false,true]]"#,
        );
    });
}
