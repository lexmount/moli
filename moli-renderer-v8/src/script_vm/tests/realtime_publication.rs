use super::*;
use crate::native_bridge::LayoutPublicationRequest;
use moli_layout::{LayoutError, LayoutFlushReason, LayoutPassRequest, LayoutViewport};

fn fixture(markup: &str) -> (StandaloneScriptVmHarness, LayoutViewport) {
    let mut vm = new_parsed_test_vm("https://realtime-publication.test/", markup);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let viewport = {
        let host = vm._context_host.borrow();
        host.layout_viewport_for_document(host.document_handle())
    };
    (vm, viewport)
}

#[test]
fn realtime_publication_screen_capture_satisfies_following_geometry_reads() {
    let (mut vm, viewport) = fixture("<!doctype html><div id=target style='width:100px'></div>");
    let before = vm.layout_pass_observability_for_test().1;
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);

    vm.eval("target.style.width='240px'").unwrap();
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "240");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
}

#[test]
fn realtime_publication_temporary_viewport_preserves_screen_and_child_geometry() {
    let (mut vm, viewport) = fixture(
        "<!doctype html><body style=margin:0><iframe id=frame style='width:50vw;height:100px;border:0'></iframe>",
    );
    assert!(viewport.css_width > 100);
    vm.eval(
        "const child=frame.contentWindow;child.document.open();\
         child.document.write('<!doctype html><body style=margin:0><div id=target style=width:100%;height:10px></div>');\
         child.document.close();globalThis.childTarget=child.document.getElementById('target')",
    ).unwrap();
    let read = "JSON.stringify([frame.offsetWidth,childTarget.offsetWidth,getComputedStyle(childTarget).width])";
    let initial = vm.eval(read).unwrap();
    let before = vm.layout_pass_observability_for_test().1;
    let publishes = vm.layout_snapshot_cache_observability_for_test().2;
    let frame = vm.document_runtime.get_element_by_id("frame").unwrap();
    let child_viewport = vm._context_host.borrow().frame_viewport(frame);

    vm.screenshot_layout_snapshot(LayoutViewport::new(100, 120, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes
    );
    assert_eq!(
        vm._context_host.borrow().frame_viewport(frame),
        child_viewport
    );
    assert_eq!(vm.eval(read).unwrap(), initial);
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[cfg(feature = "devtools")]
#[test]
fn realtime_paint_consumes_the_numeric_result_after_offset_reads() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        html, body { margin: 0 }
        #containing { position: relative; width: 200px; height: 50px }
        #sample { position: absolute; left: 0; top: 0; background: lime }
        #content { width: 20px; height: 30px }
        </style>
        <section id=containing><div id=sample><div id=content></div></div></section>"#,
    );
    vm.publish_layout_for_test().unwrap();
    let host = vm.context_host_weak_for_test().upgrade().unwrap();
    let solves = || host.borrow().realtime_main_numeric_solves_for_test();
    let before = solves();
    assert_eq!(
        vm.eval("content.style.width='140px';sample.offsetWidth")
            .unwrap(),
        "140"
    );
    assert_eq!(solves(), before + 1);
    let snapshot = vm
        .paint_current_screen_layout(
            None,
            viewport,
            moli_layout::PaintCaptureRequest::viewport(),
            LayoutFlushReason::Screenshot,
        )
        .unwrap()
        .unwrap();
    assert_eq!(solves(), before + 1);
    let painted = moli_paint::raster_snapshot(&snapshot).unwrap();
    assert_eq!(&painted.rgba[120 * 4..121 * 4], [0, 255, 0, 255]);
    assert_eq!(
        vm.eval("document.elementFromPoint(120,1).id").unwrap(),
        "content"
    );
    assert_eq!(solves(), before + 1);
    assert_eq!(
        vm.layout_pass_observability_for_test()
            .3
            .unwrap()
            .subtree_layout_root_count,
        1
    );
}

#[test]
fn realtime_canonical_capture_resumes_layout_with_the_latest_scroll() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        html, body { margin: 0 }
        #scroller { width: 64px; height: 20px; overflow: hidden }
        #scroller div { height: 20px }
        #containing { position: relative; width: 200px; height: 50px }
        #sample { position: absolute; left: 0; top: 0 }
        #content { width: 20px; height: 30px }
        </style>
        <div id=scroller><div style="background:red"></div><div style="background:blue"></div></div>
        <section id=containing><div id=sample><div id=content></div></div></section>"#,
    );
    vm.publish_layout_for_test().unwrap();
    let publications = vm.layout_snapshot_cache_observability_for_test().2;
    assert_eq!(
        vm.eval("content.style.width='140px';sample.offsetWidth")
            .unwrap(),
        "140"
    );
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publications
    );
    // Sample a native scroll commit before its observable work publishes geometry.
    let scroller = vm.document_runtime.get_element_by_id("scroller").unwrap();
    assert!(
        vm.document_runtime
            .dom_host_mut()
            .node_mut(scroller)
            .unwrap()
            .data_mut()
            .as_element_mut()
            .unwrap()
            .set_scroll_top(20.0)
    );
    vm._context_host
        .borrow()
        .note_realtime_scroll_change(Some(scroller));

    let snapshot = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    let painted = moli_paint::raster_snapshot(&snapshot).unwrap();
    assert_eq!(&painted.rgba[..4], [0, 0, 255, 255]);
    assert_eq!(
        vm.layout_pass_observability_for_test()
            .3
            .unwrap()
            .subtree_layout_root_count,
        1
    );
    assert_eq!(
        vm.eval("document.elementFromPoint(120,25).id").unwrap(),
        "content"
    );
}

#[test]
fn realtime_canonical_capture_paints_the_current_canvas_outside_the_measured_scope() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        html, body { margin: 0; background: white }
        canvas { display: block }
        #containing { position: relative; width: 200px; height: 50px }
        #sample { position: absolute; left: 0; top: 0 }
        #content { width: 20px; height: 30px }
        </style>
        <canvas id=surface width=16 height=16></canvas>
        <section id=containing><div id=sample><div id=content></div></div></section>"#,
    );
    vm.eval(
        "function paintCanvas(color) {
            const context = surface.getContext('2d');
            context.fillStyle = color;
            context.fillRect(0, 0, surface.width, surface.height);
        }
        paintCanvas('red');",
    )
    .unwrap();
    let capture = |vm: &mut StandaloneScriptVmHarness| {
        let snapshot = vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
        moli_paint::raster_snapshot(&snapshot).unwrap()
    };
    assert_eq!(&capture(&mut vm).rgba[..4], [255, 0, 0, 255]);

    for (script, expected_width, expected_pixel) in [
        (
            "content.style.width='140px'; sample.offsetWidth",
            "140",
            [255, 0, 0, 255],
        ),
        (
            "content.style.width='20px'; const measured = sample.offsetWidth;
             paintCanvas('blue'); measured",
            "20",
            [0, 0, 255, 255],
        ),
    ] {
        let publications = vm.layout_snapshot_cache_observability_for_test().2;
        assert_eq!(vm.eval(script).unwrap(), expected_width);
        assert_eq!(
            vm.layout_snapshot_cache_observability_for_test().2,
            publications
        );
        assert_eq!(&capture(&mut vm).rgba[..4], expected_pixel);
        assert_eq!(
            vm.layout_pass_observability_for_test()
                .3
                .unwrap()
                .subtree_layout_root_count,
            1
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn realtime_failed_capture_cannot_revalidate_geometry_after_style_only_layout() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        #containing { position: relative; width: 200px; height: 50px }
        #sample { position: absolute; top: 0; left: 0; width: 20px; height: 30px }
        #sample:hover { width: 140px }
        </style>
        <section id=containing><div id=sample></div></section>"#,
    );
    vm.publish_layout_for_test().unwrap();
    let host = vm._context_host.clone();
    let sample = vm.document_runtime.get_element_by_id("sample").unwrap();
    let version = || {
        let host = host.borrow();
        host.dom_host()
            .document_layout_version(host.document_handle())
    };
    let revision = version();
    let original = host.borrow().published_offset_size_for_test(sample);
    let publications = vm.layout_snapshot_cache_observability_for_test().2;
    assert!(
        host.borrow_mut()
            .set_hovered_element_for_input(Some(sample))
    );
    assert_eq!(version(), revision);
    assert_eq!(vm.eval("sample.offsetWidth").unwrap(), "140");
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publications
    );

    let result = vm.with_fresh_layout_pass::<()>(
        LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Screenshot),
        LayoutPublicationRequest::Screen,
        |pass| {
            assert_eq!(pass.metrics.subtree_layout_root_count, 1);
            Err(LayoutError::source_contract(
                "test capture",
                "output consumption failed",
            ))
        },
    );
    assert!(matches!(result, Err(LayoutError::SourceContract { .. })));
    assert_eq!(
        host.borrow().published_offset_size_for_test(sample),
        original
    );
    assert_eq!(
        vm.eval("sample.getBoundingClientRect().width").unwrap(),
        "140"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn realtime_paint_refreshes_selection_changed_after_a_scoped_size_read() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for screencast in [false, true] {
                let (mut vm, viewport) = fixture(
                    r#"<!doctype html><style>
                    html, body { margin: 0; background: white }
                    #containing { position:relative; width:850px; border:2px solid }
                    #sample { position:absolute; left:12.25%; font:32px serif; padding:2px }
                    </style>
                    <section id=containing><div style="height:25px"><div id=sample><span>Text with a varying width</span></div></div></section>"#,
                );
                vm.publish_layout_for_test().unwrap();
                let session = screencast.then(crate::runtime::RendererScreencastPaintSession::default);
                let capture = |vm: &mut StandaloneScriptVmHarness| {
                    let snapshot = vm
                        .paint_current_screen_layout(
                            session.as_ref(),
                            viewport,
                            moli_layout::PaintCaptureRequest::viewport(),
                            LayoutFlushReason::Screenshot,
                        )
                        .unwrap()
                        .unwrap_or_else(|| vm.screenshot_layout_snapshot(viewport).unwrap().unwrap());
                    moli_paint::raster_snapshot(&snapshot).unwrap()
                };
                let shows_selection = |rgba: &[u8]| {
                    rgba.as_chunks::<4>().0.contains(&[180, 213, 255, 255])
                };
                assert!(!shows_selection(&capture(&mut vm).rgba));
                let host = vm.context_host_weak_for_test().upgrade().unwrap();
                let solves = host.borrow().realtime_main_numeric_solves_for_test();
                let publications = vm.layout_snapshot_cache_observability_for_test().2;
                let previous_width = vm.eval("sample.offsetWidth").unwrap();
                let width = vm.eval("sample.style.fontSize='18px';sample.offsetWidth").unwrap();
                assert_ne!(width, previous_width);
                assert_eq!(
                    host.borrow().realtime_main_numeric_solves_for_test(),
                    solves + 1
                );
                assert_eq!(vm.layout_snapshot_cache_observability_for_test().2, publications);
                assert_eq!(
                    vm.eval("getSelection().selectAllChildren(sample);getSelection().toString()")
                        .unwrap(),
                    "Text with a varying width"
                );
                assert!(
                    shows_selection(&capture(&mut vm).rgba),
                    "the new selection should be painted (screencast={screencast})"
                );
            }
        })
        .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn realtime_publication_hover_refreshes_screen_after_temporary_viewport() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mut vm, viewport) = fixture(
                r#"<!doctype html><style>
        html, body { margin: 0 }
        #target { width: 100px; height: 40px; background: red }
        #target:hover { width: 160px; background: lime }
        </style><div id=target></div>"#,
            );
            let session = crate::runtime::RendererScreencastPaintSession::default();
            let paint = |vm: &mut StandaloneScriptVmHarness| {
                let snapshot = vm
                    .paint_current_screen_layout(
                        Some(&session),
                        viewport,
                        moli_layout::PaintCaptureRequest::viewport(),
                        LayoutFlushReason::RenderingOpportunity,
                    )
                    .unwrap()
                    .unwrap();
                moli_paint::raster_snapshot(&snapshot).unwrap()
            };
            assert_eq!(&paint(&mut vm).rgba[..4], [255, 0, 0, 255]);
            let builds = vm.layout_pass_observability_for_test().1;

            vm.screenshot_layout_snapshot(LayoutViewport::new(100, 120, 1.0))
                .unwrap()
                .unwrap();
            assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
            assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);

            let hit = vm.mouse_input_surface_hit(16., 16., "mousemove").unwrap();
            assert!(
                vm._context_host
                    .borrow_mut()
                    .set_hovered_element_for_input(hit.hover_source())
            );
            assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "160");
            assert_eq!(&paint(&mut vm).rgba[..4], [0, 255, 0, 255]);
            assert_eq!(vm.layout_pass_observability_for_test().1, builds + 2);
        })
        .await;
}

#[test]
fn realtime_publication_temporary_viewport_preserves_screen_container_query_sizes() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        #box { container-type: inline-size; width: 50vw }
        #target { color: red }
        @container (width >= 100px) { #target { color: green } }
        </style><div id=box><div id=target></div></div>"#,
    );
    assert!(viewport.css_width >= 200);
    let color = "getComputedStyle(target).color";
    assert_eq!(vm.eval(color).unwrap(), "rgb(0, 128, 0)");
    let builds = vm.layout_pass_observability_for_test().1;
    vm.screenshot_layout_snapshot(LayoutViewport::new(100, 120, 1.0))
        .unwrap()
        .unwrap();
    assert_eq!(vm.eval(color).unwrap(), "rgb(0, 128, 0)");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
}

#[test]
fn realtime_publication_container_queries_keep_their_width_with_overlay_scrollbars() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        .scroller { width: 200px; height: 100px; overflow-y: auto }
        .query { container-type: inline-size }
        .content { height: 200px }
        @container (width < 190px) { #content { height: 50px } }
        @container (width >= 180px) { #short { height: 50px } }
        </style>
        <div id=scroller class=scroller><div id=query class=query><div id=content class=content></div></div></div>
        <div id=other class=scroller><div class=query><div id=short class=content></div></div></div>"#,
    );
    let read = "JSON.stringify([scroller.clientWidth, query.offsetWidth, getComputedStyle(content).height, other.clientWidth])";
    let initial = vm.eval(read).unwrap();
    assert_eq!(initial, r#"[200,200,"200px",200]"#);
    let builds = vm.layout_pass_observability_for_test().1;
    vm.eval("content.style.borderBottom = '2px solid';")
        .unwrap();
    assert_eq!(vm.eval(read).unwrap(), initial);
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    vm.eval("content.style.height = '40px'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), r#"[200,200,"40px",200]"#);
}

#[test]
fn realtime_publication_container_queries_resolve_with_overflowing_ancestors() {
    let (mut vm, _) = fixture(
        r#"<!doctype html><style>
        .scroller { width: 200px; height: 100px; overflow-y: auto }
        .content { height: 200px }
        #query { container: main / inline-size }
        #trigger { container: trigger / inline-size; width: 300px }
        #nested { container: nested / inline-size; width: 100px }
        @container main (width < 190px) { #cycle { height: 50px } }
        @container trigger (width >= 300px) { #nested { width: 200px } }
        @container nested (width >= 200px) { #shortened { height: 50px } }
        </style>
        <div id=scroller class=scroller><div id=query><div id=cycle class=content></div></div></div>
        <div id=trigger><div id=nested><div id=other class=scroller><div id=shortened class=content></div></div></div></div>"#,
    );
    assert_eq!(
        vm.eval(
            "JSON.stringify([scroller.clientWidth, query.offsetWidth, cycle.offsetHeight, other.clientWidth, shortened.offsetHeight])",
        )
        .unwrap(),
        "[200,200,200,200,50]"
    );
}

#[test]
fn realtime_publication_container_query_can_reveal_three_scrollable_ancestors() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        .scroll { overflow-y: auto }
        #outer { width: 200px; max-height: 100px }
        #middle { max-height: 200px }
        #inner { max-height: 300px }
        #query { container: q / inline-size }
        #content { height: 50px }
        @container q (width >= 195px) { #content { height: 350px } }
        @container q (width < 195px) { #content { height: 250px } }
        @container q (width < 180px) { #content { height: 350px } }
        </style><div id=outer class=scroll><div id=middle class=scroll><div id=inner class=scroll>
        <div id=query><div id=content></div></div></div></div></div>"#,
    );
    let read = "JSON.stringify([outer.clientWidth, middle.clientWidth, inner.clientWidth, query.offsetWidth, content.offsetHeight])";
    assert_eq!(vm.eval(read).unwrap(), "[200,200,200,200,350]");
    assert_eq!(
        vm.eval("[outer,middle,inner].every(el=>el.scrollHeight>el.clientHeight)")
            .unwrap(),
        "true",
    );
    let builds = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval(read).unwrap(), "[200,200,200,200,350]");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
}

#[test]
fn realtime_publication_inline_block_query_size_excludes_child_intrinsic_width() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        .query { display:inline-block; container-type:inline-size; vertical-align:top }
        #automatic { padding:3px; border:2px solid }
        #intrinsic { width:max-content; contain-intrinsic-width:120px }
        .content { width:200px; height:20px }
        @container (width >= 100px) { .content { width:50px } }
        </style><div id=automatic class=query><div id=child class=content></div></div>
        <div id=intrinsic class=query><div id=other class=content></div></div>"#,
    );
    let read = "JSON.stringify([automatic.offsetWidth, automatic.offsetHeight, child.offsetWidth, intrinsic.offsetWidth, other.offsetWidth])";
    assert_eq!(vm.eval(read).unwrap(), "[10,30,200,120,50]");
    vm.eval("child.style.width = '250px'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[10,30,250,120,50]");
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
}

#[test]
fn realtime_publication_query_size_containment_keeps_explicit_grid_tracks() {
    let (mut vm, _) = fixture(
        r#"<!doctype html><style>
        .grid { display: inline-grid; container-type: size;
                grid-template-columns: 100px auto; grid-template-rows: 50px auto }
        #item { grid-area: 2 / 2; width: 200px; height: 150px }
        #fallback { contain-intrinsic-width: 25px }
        </style>
        <div id=empty class=grid></div>
        <div id=populated class=grid><div id=item></div></div>
        <div id=fallback class=grid></div>"#,
    );
    assert_eq!(
        vm.eval(
            "JSON.stringify([empty, populated, item, fallback].map(el => [el.offsetWidth, el.offsetHeight]))",
        )
        .unwrap(),
        "[[100,50],[100,50],[200,150],[25,50]]"
    );
}

#[test]
fn realtime_publication_size_contained_pane_does_not_shrink_its_sibling() {
    let (mut vm, _) = fixture(
        r#"<!doctype html><style>
        body { margin: 0; display: flex; flex-direction: column; height: 300px }
        #overview, #split { min-height: 0 }
        #split { display: flex; flex: auto }
        #pane { contain: size layout style; flex: auto }
        #tab { height: 28px }
        @container (width > 0px) { #tab { height: 50px } }
        </style>
        <div id=overview><div style="height:81px;position:relative;z-index:1"></div></div>
        <div id=split><div id=pane><div id=tab></div><div style="height:610px"></div></div></div>"#,
    );
    let read = "JSON.stringify([overview.offsetHeight, pane.offsetHeight, tab.offsetHeight,
                                document.elementFromPoint(10, 90).id])";
    assert_eq!(vm.eval(read).unwrap(), r#"[81,219,28,"tab"]"#);
    vm.eval("pane.style.contain = 'inline-size layout style'")
        .unwrap();
    assert_eq!(
        vm.eval("String(overview.offsetHeight < 81)").unwrap(),
        "true"
    );
    vm.eval("pane.style.contain = 'strict'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), r#"[81,219,28,"tab"]"#);
}

#[test]
fn realtime_publication_query_size_containment_excludes_children_from_auto_block_size() {
    let (mut vm, viewport) = fixture(
        r#"<!doctype html><style>
        .box { container-type: size; width: 200px }
        #child { height: 300px }
        @container (height >= 200px) { #child { height: 100px } }
        #fallback { contain-intrinsic-height: 40px; padding: 2px; border: 1px solid }
        #overflow, #ratioChild { height: 50% }
        #ratio { aspect-ratio: 2 }
        </style>
        <div id=box class=box><div id=child></div></div>
        <div id=fallback class=box><div id=overflow><div style="height:80px"></div></div></div>
        <div id=ratio class=box><div id=ratioChild></div></div>"#,
    );
    let read = "JSON.stringify([box, child, fallback, overflow, ratio, ratioChild].map(el => el.offsetHeight))";
    assert_eq!(vm.eval(read).unwrap(), "[0,300,46,80,100,50]");
    vm.eval("child.style.height = '400px'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[0,400,46,80,100,50]");
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
}

#[test]
fn realtime_publication_transient_intent_does_not_publish_even_with_screenshot_reason() {
    let (mut vm, viewport) = fixture("<!doctype html><div id=target style='width:100px'></div>");
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    let before = vm.layout_pass_observability_for_test().1;
    let publishes = vm.layout_snapshot_cache_observability_for_test().2;
    vm.eval("target.style.width='240px'").unwrap();
    vm.paint_layout_snapshot(
        viewport,
        LayoutFlushReason::Screenshot,
        LayoutPublicationRequest::Transient,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "240");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "240");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
}

#[test]
fn realtime_publication_rejects_changed_inputs_without_overwriting_the_screen_tree() {
    let (mut vm, viewport) = fixture("<!doctype html><div id=target style='width:100px'></div>");
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    let before = vm.layout_pass_observability_for_test().1;
    let publishes = vm.layout_snapshot_cache_observability_for_test().2;
    let host = vm._context_host.clone();
    let error = vm
        .with_fresh_layout_pass(
            LayoutPassRequest::new(viewport, LayoutFlushReason::Test),
            LayoutPublicationRequest::Screen,
            |_| {
                // A source change during native output consumption must not be
                // assigned to geometry calculated before that change.
                host.borrow().note_realtime_layout_input_change();
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(error, LayoutError::SourceContract { .. }));
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
}

#[test]
fn realtime_publication_consumes_contents_updates_only_after_success() {
    let (mut vm, viewport) = fixture(concat!(
        "<!doctype html><div id=wrapper style='display:contents'><div id=child>",
        "rendered</div></div>",
    ));
    assert_eq!(
        vm.eval("String(child.getClientRects().length)").unwrap(),
        "1"
    );
    let host = vm._context_host.clone();
    let (document, root, wrapper) = {
        let host = host.borrow();
        let document = host.document_handle();
        let dom = host.dom_host().dom();
        let root = dom.document_element_handle_for_document(document).unwrap();
        let wrapper = vm.document_runtime.get_element_by_id("wrapper").unwrap();
        (document, root, wrapper)
    };
    vm.eval("wrapper.style.display='none'").unwrap();
    let pending = || {
        host.borrow()
            .dom_host()
            .tracked_layout_updates(document, root)
            .unwrap()
            .contains_key(&wrapper)
    };
    assert!(pending());
    let request = LayoutPassRequest::new(viewport, LayoutFlushReason::Test);
    vm.with_fresh_layout_pass(request, LayoutPublicationRequest::Transient, |_| Ok(()))
        .unwrap();
    assert!(pending());

    let error = vm
        .with_fresh_layout_pass::<()>(request, LayoutPublicationRequest::Screen, |_| {
            Err(LayoutError::source_contract(
                "test",
                "output consumption failed",
            ))
        })
        .unwrap_err();
    assert!(matches!(error, LayoutError::SourceContract { .. }));
    assert!(pending());
    assert_eq!(
        vm.eval("String(child.getClientRects().length)").unwrap(),
        "0"
    );
    assert!(!pending());
}

#[test]
fn realtime_publication_temporary_media_failure_preserves_screen_geometry() {
    let (mut vm, viewport) = fixture(
        "<!doctype html><style>#target{width:40px}@media print{#target{width:80px}}</style><div id=target></div>",
    );
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "40");
    let builds = vm.layout_pass_observability_for_test().1;
    let publishes = vm.layout_snapshot_cache_observability_for_test().2;
    let environment = {
        let host = vm._context_host.borrow();
        let mut media = host.emulated_media().clone();
        media.media = Some("print".to_owned());
        crate::style_engine::StyloStyleEnvironment::from_emulated_media(&media)
    };
    let error = vm
        .with_fresh_layout_pass_in_environment::<()>(
            LayoutPassRequest::new(viewport, LayoutFlushReason::Print),
            LayoutPublicationRequest::Transient,
            Some(environment),
            |_| {
                Err(LayoutError::source_contract(
                    "test capture",
                    "output consumption failed",
                ))
            },
        )
        .unwrap_err();
    assert!(matches!(error, LayoutError::SourceContract { .. }));
    assert_eq!(vm.eval("JSON.stringify([target.offsetWidth,getComputedStyle(target).width,matchMedia('print').matches])").unwrap(), "[40,\"40px\",false]");
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
    assert_eq!(
        vm.layout_snapshot_cache_observability_for_test().2,
        publishes
    );

    // A temporary environment must never receive a canonical screen stamp,
    // even when a caller provides an ordinary screenshot reason.
    let error = vm
        .with_fresh_layout_pass_in_environment(
            LayoutPassRequest::new(viewport, LayoutFlushReason::Screenshot),
            LayoutPublicationRequest::Screen,
            Some(environment),
            |_| Ok(()),
        )
        .unwrap_err();
    assert!(matches!(error, LayoutError::SourceContract { .. }));
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
}

#[test]
fn realtime_publication_positioned_table_tracks_rows_and_pins_header_cells() {
    let (mut vm, _) = fixture(
        r#"<!doctype html><style>
          body { margin: 0 }
          #scroller { overflow: auto; position: relative; width: 200px; height: 100px }
          table { position: absolute; inset: 0; width: 100%; height: 100%; table-layout: fixed; border-spacing: 0 }
          thead { position: sticky; top: 0; background: white; z-index: 2 }
          th, td { padding: 0 }
          th { height: 24px }
          td { height: 200px }
        </style>
        <div id=scroller><table id=grid><thead id=head><tr id=row><th id=label>Name</th></tr></thead>
        <tbody><tr><td id=cell>Body</td></tr></tbody></table></div>"#,
    );
    let read = "JSON.stringify([grid.offsetHeight, scroller.scrollTop,
        ...[head, row, label, cell].map(el => el.getBoundingClientRect().y),
        document.elementFromPoint(10, 10).id])";
    assert_eq!(vm.eval(read).unwrap(), r#"[224,0,0,0,0,24,"label"]"#);
    vm.eval("scroller.scrollTop = 51").unwrap();
    assert_eq!(vm.eval(read).unwrap(), r#"[224,51,0,0,0,-27,"label"]"#);
    vm.eval("scroller.scrollTop = 500").unwrap();
    assert_eq!(vm.eval(read).unwrap(), r#"[224,124,0,0,0,-100,"label"]"#);
    vm.eval("cell.style.height = '20px'").unwrap();
    assert_eq!(vm.eval("grid.offsetHeight").unwrap(), "100");
}
