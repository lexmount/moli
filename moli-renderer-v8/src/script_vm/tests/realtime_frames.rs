use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::*;
use moli_page_types::LayoutPolicy;

fn frame_fixture(policy: LayoutPolicy, width: u32, height: u32) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://realtime-frame.test/",
        &format!(
            "<!doctype html><body style=margin:0><iframe id=frame style='width:{width}px;height:{height}px;border:0'></iframe>",
        ),
    );
    vm.set_layout_policy(policy);
    vm.eval(
        "globalThis.child=frame.contentWindow;child.document.open();\
         child.document.write('<!doctype html><html style=overflow:hidden><body style=margin:0><div id=fixed style=width:100px;height:30px></div><div id=percent style=width:50%;height:20px></div>');\
         child.document.close();globalThis.fixed=child.document.getElementById('fixed');\
         globalThis.percent=child.document.getElementById('percent')",
    ).unwrap();
    vm
}

// The element `c` of the frame stands 500 px below its top, in a list that scrolls by
// 200 px for it. The outer page has an element with the same id further down.
const FRAGMENT_CHILD: &str = "<!doctype html><style>body, p { margin:0 } p { height:100px }</style>
    <div style='height:500px'></div>
    <div id=list style='height:100px; overflow:auto'><p>a<p>b<p id=c>c<p>d</div>
    <div style='height:3000px'></div>
    <a id=toTarget href='#c'>c</a><a id=toTop href='#top'>top</a>
    <a id=toStart href='#'>start</a>";

#[tokio::test(flavor = "current_thread")]
async fn fragment_navigations_scroll_the_document_of_a_frame() {
    let server = StaticHttpServer::spawn_with_responder(
        1,
        "Content-Type: text/html; charset=utf-8\r\n",
        |_, _| FRAGMENT_CHILD.to_owned(),
    )
    .await;
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        server.base_url().join("parent").unwrap().as_str(),
        "<!doctype html><body style='margin:0'><div style='height:900px'></div><p id=c>Outer",
        &loader,
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.eval(
        r#"
        globalThis.loads = 0;
        const frame = document.createElement('iframe');
        frame.name = 'inner';
        frame.style.cssText = 'display:block;width:300px;height:200px;border:0';
        frame.onload = () => ++loads;
        frame.src = '/child';
        document.body.prepend(frame);
        const outerLink = document.createElement('a');
        outerLink.href = '/child#c';
        outerLink.target = 'inner';
        document.body.append(outerLink);
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "1",
        "the child should load",
    )
    .await;
    vm.eval(
        r#"
        const child = frame.contentWindow;
        const original = child.document;
        const inner = id => original.getElementById(id);
        const events = [];
        child.navigation.onnavigate = event =>
          events.push([event.navigationType, event.destination.sameDocument]);
        globalThis.place = () => [child.scrollY, inner('list').scrollTop, scrollY].join();
        ''
    "#,
    )
    .unwrap();

    for (action, position) in [
        ("child.location.hash = 'c'", "500,200,0"),
        (
            "child.scrollTo(0, 0); inner('list').scrollTop = 0; inner('toTarget').click()",
            "500,200,0",
        ),
        ("inner('toTop').click()", "0,200,0"),
        (
            "child.scrollTo(0, 100); child.location.hash = 'missing'",
            "100,200,0",
        ),
        (
            "child.scrollTo(0, 130); inner('list').scrollTop = 0; outerLink.click()",
            "500,200,0",
        ),
    ] {
        vm.eval(&format!("{action}; ''")).unwrap();
        assert_eq!(vm.eval("place()").unwrap(), position, "{action}");
    }
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["push",true],["replace",true],["push",true],["push",true],["push",true]]"#
    );

    vm.eval("child.history.back(); ''").unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "place()",
        "130,200,0",
        "history should restore the position of the frame",
    )
    .await;

    vm.eval(
        r#"
        child.navigation.onnavigate = event =>
          event.intercept({ scroll: 'manual', handler() { event.scroll(); } });
        child.location.hash = 'c';
        ''
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("place()").unwrap(), "500,200,0");
    assert_eq!(
        vm.eval("[child.document === original, loads].join()")
            .unwrap(),
        "true,1"
    );
    assert_eq!(server.finish_targets().await, vec!["/child"]);
}

/// The click used to load the document of the frame again.
#[tokio::test(flavor = "current_thread")]
async fn a_link_to_an_empty_fragment_keeps_the_document_of_a_frame() {
    let requests = Arc::new(AtomicUsize::new(0));
    let request_counter = Arc::clone(&requests);
    // The second response lets a wrong load finish, so that it is counted.
    let server = StaticHttpServer::spawn_with_responder(
        2,
        "Content-Type: text/html; charset=utf-8\r\n",
        move |_, _| {
            request_counter.fetch_add(1, Ordering::Relaxed);
            FRAGMENT_CHILD.to_owned()
        },
    )
    .await;
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        server.base_url().join("parent").unwrap().as_str(),
        "<!doctype html><body style='margin:0'>",
        &loader,
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.eval(
        r#"
        globalThis.loads = 0;
        globalThis.isSettled = false;
        const frame = document.createElement('iframe');
        frame.style.cssText = 'display:block;width:300px;height:200px;border:0';
        frame.onload = () => ++loads;
        frame.src = '/child#c';
        document.body.append(frame);
        ''
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(loads)",
        "1",
        "the frame should load",
    )
    .await;

    vm.eval(
        r#"
        const original = frame.contentDocument;
        frame.contentWindow.scrollTo(0, 300);
        original.getElementById('toStart').click();
        setTimeout(() => { isSettled = true; }, 100);
        ''
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(isSettled)",
        "true",
        "the click should settle",
    )
    .await;

    assert_eq!(
        vm.eval("[loads, frame.contentDocument === original, frame.contentWindow.scrollY].join()")
            .unwrap(),
        "1,true,0"
    );
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn fragments_scroll_a_main_document_only_to_an_element_or_its_top() {
    // A document with an opaque origin has no navigation events.
    for url in ["https://realtime-frame.test/", "data:text/html,opaque"] {
        let mut vm = new_parsed_test_vm(url, FRAGMENT_CHILD);
        vm.set_layout_policy(LayoutPolicy::Realtime);

        for (action, position) in [
            ("location.hash = 'c'", "500"),
            ("scrollTo(0, 300); location.hash = 'missing'", "300"),
            ("location.hash = 'TOP'", "0"),
            ("scrollTo(0, 300); location.hash = '%74op'", "0"),
            ("scrollTo(0, 300); location.href = '#'", "0"),
        ] {
            vm.eval(&format!("{action}; ''")).unwrap();
            assert_eq!(
                vm.eval("String(scrollY)").unwrap(),
                position,
                "{action} in {url}"
            );
        }
    }
}

#[test]
fn fragment_scroll_and_target_use_the_same_anchor() {
    let mut vm = new_parsed_test_vm(
        "https://realtime-frame.test/",
        "<!doctype html><style>* { margin:0 } body { height:5000px } a, p {position:absolute}</style>
         <a name='' style='top:100px'>empty</a>
         <a name='c' style='top:200px'>named</a>
         <p id='c' style='top:400px'>id</p>
         <p id='%63' style='top:600px'>literal</p>
         <p id='top' style='top:800px'>top</p>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    for (fragment, expected) in [
        ("#c", "c,400"),
        ("#%63", "%63,600"),
        ("#%74op", "top,800"),
        ("#", ",0"),
    ] {
        let result = vm.eval(&format!(
            "location.href = '{fragment}'; [document.querySelector(':target')?.id, scrollY].join()"
        )).unwrap();
        assert_eq!(result, expected, "{fragment}");
    }
}

#[test]
fn child_window_scrolling_stops_at_the_child_scrollport_edges() {
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = frame_fixture(policy, 200, 200);
        assert_eq!(
            vm.eval(
                r#"
                child.document.documentElement.style.overflow = "auto";
                child.document.body.innerHTML = '<div style="width:1000px;height:1200px"></div>';
                const root = child.document.documentElement;
                child.scrollTo({left: root.scrollWidth, top: root.scrollHeight});
                const atEdge = [child.scrollX, child.scrollY];
                child.scrollBy(10, 10);
                const pastEdge = [child.scrollX, child.scrollY];
                child.scrollTo(-10, -10);
                JSON.stringify([atEdge, pastEdge, [child.scrollX, child.scrollY]])
            "#
            )
            .unwrap(),
            "[[800,1000],[800,1000],[0,0]]",
            "{policy:?}"
        );
    }
}

#[test]
fn borrowed_scroll_methods_use_the_receiver_position_and_scrollport() {
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = frame_fixture(policy, 200, 200);
        assert_eq!(
            vm.eval(
                r#"
                document.body.style.height = '2400px';
                child.document.documentElement.style.overflow = 'auto';
                child.document.body.innerHTML = '<div style="height:1200px"></div>';
                const positions = () => [scrollY, child.scrollY];
                window.scrollTo.call(child, {top: 100});
                const first = positions();
                window.scrollBy.call(child, 0, 100);
                const second = positions();
                child.scroll.call(window, 0, 23);
                window.scrollBy.call(child, {top: 2000});
                JSON.stringify([first, second, positions()])
                "#,
            )
            .unwrap(),
            "[[0,100],[0,200],[23,1000]]",
            "{policy:?}"
        );
    }
}

#[test]
fn scroll_results_follow_the_receiver_and_conversion_errors_follow_the_callee() {
    let mut vm = frame_fixture(LayoutPolicy::Lazy, 200, 200);
    vm.eval(r#"
        globalThis.scrollCheck = 'pending';
        (async () => {
          for (const method of ['scroll', 'scrollTo', 'scrollBy']) {
            for (const [callee, receiver] of [[window, child], [child, window]]) {
              const call = options => callee[method].call(receiver, options);
              const done = call({top: 0});
              if (Object.getPrototypeOf(done) !== receiver.Promise.prototype)
                return method + ' promise';
              const result = await done;
              if (Object.getPrototypeOf(result) !== receiver.Object.prototype || result.interrupted !== false)
                return method + ' result';
              const failed = call({behavior: 'invalid'});
              if (Object.getPrototypeOf(failed) !== callee.Promise.prototype)
                return method + ' rejection';
              const reason = await failed.catch(error => error);
              if (!(reason instanceof callee.TypeError)) return method + ' conversion';
            }
          }
          let calls = 0;
          const result = await window.scrollTo.call(child, {
            get left() { frame.remove(); ++calls; return 10; },
            get top() { ++calls; return 12; }
          });
          return calls === 2 && result.interrupted === false && scrollY === 0 ? 'ok' : 'removed';
        })().then(value => scrollCheck = value, error => scrollCheck = String(error));
    "#).unwrap();
    assert_eq!(vm.eval("scrollCheck").unwrap(), "ok");
}

#[test]
fn borrowed_match_media_tracks_the_receiver_across_frame_resizes() {
    let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
    assert_eq!(
        vm.eval(
            r#"
            const query = '(width: 320px)';
            const inner = window.matchMedia.call(child, query);
            const outer = child.matchMedia.call(window, query);
            const read = () => [inner.matches, outer.matches];
            const before = read();
            frame.style.width = '700px';
            JSON.stringify([before, read()])
            "#,
        )
        .unwrap(),
        "[[true,false],[false,false]]"
    );
}

#[test]
fn realtime_frame_viewport_reads_refresh_ancestors_and_use_the_receiver_realm() {
    let mut vm = new_parsed_test_vm("https://realtime-frame.test/", "<!doctype html><body>");
    vm.set_layout_policy(LayoutPolicy::Realtime);
    // Run the identical synchronous fixture against the release CDP entry and
    // Chromium. Neither screenshots nor lifecycle callbacks can refresh a read.
    let fixture = include_str!("../../../tests/fixtures/realtime-frame-viewport-reads.js");
    let result = vm.eval(&format!("JSON.stringify({fixture})")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(
        vm.layout_pass_observability_for_test()
            .3
            .unwrap()
            .paint_operation_count,
        0
    );
}

#[test]
fn realtime_frame_viewport_reads_share_current_layout_and_propagate_failures() {
    for (read, expected) in [
        ("String(query.matches)", "true"),
        ("String(rule.matches)", "true"),
        ("String(constructedRule.matches)", "true"),
        ("String(child.matchMedia('(width:400px)').matches)", "true"),
        ("String(viewport.width)", "400"),
        ("String(viewport.height)", "120"),
    ] {
        let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
        vm.eval(
            r#"
            globalThis.viewport = child.visualViewport;
            globalThis.query = child.matchMedia('(width:400px)');
            const style = document.createElement('style');
            style.textContent = '@media (width:400px) {}';
            child.document.head.append(style);
            globalThis.rule = style.sheet.cssRules[0];
            const sheet = new child.CSSStyleSheet();
            sheet.replaceSync(style.textContent);
            globalThis.constructedRule = sheet.cssRules[0];
            frame.offsetWidth
            "#,
        )
        .unwrap();
        let before = vm.layout_pass_observability_for_test().1;
        vm.eval("frame.style.width='400px';frame.style.height='120px'")
            .unwrap();
        vm._context_host
            .borrow()
            .simulate_active_layout_pass_for_test(true);
        let result = vm.eval(read);
        vm._context_host
            .borrow()
            .simulate_active_layout_pass_for_test(false);
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("Layout failed:"),
            "{read}: {error}"
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, before);
        assert_eq!(vm.eval(read).unwrap(), expected, "{read}");
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        assert_eq!(vm.eval(read).unwrap(), expected, "{read}");
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    }
}

#[test]
fn viewport_reads_without_realtime_reuse_published_layout() {
    for policy in [
        LayoutPolicy::Mock,
        LayoutPolicy::Lazy,
        LayoutPolicy::Realtime,
    ] {
        let mut vm = frame_fixture(policy, 320, 100);
        vm.eval("globalThis.viewport=child.visualViewport;globalThis.query=child.matchMedia('(width:400px)');frame.offsetWidth")
            .unwrap();
        let before = vm.layout_pass_observability_for_test().1;
        vm.eval("frame.style.width='400px';document.body.style.width='800px'")
            .unwrap();
        // Root viewport sizes do not depend on a descendant's box. Reading
        // them or a root media query must not unnecessarily flush the tree.
        vm.eval("visualViewport.width;visualViewport.height;matchMedia('(min-width:1px)').matches")
            .unwrap();
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            before,
            "{policy:?}"
        );
        if policy != LayoutPolicy::Realtime {
            let read = "JSON.stringify([viewport.width, viewport.height, query.matches, child.matchMedia('(width:400px)').matches])";
            for _ in 0..2 {
                let values = vm.eval(read).unwrap();
                if policy == LayoutPolicy::Lazy {
                    assert_eq!(values, "[320,100,false,false]");
                }
                assert_eq!(
                    vm.layout_pass_observability_for_test().1,
                    before,
                    "{policy:?}"
                );
            }
            assert!(
                !vm._context_host
                    .borrow()
                    .realtime_layout_allocated_for_test()
            );
        }
    }
}

#[test]
fn lazy_frame_viewport_tracks_the_browsing_context_lifetime() {
    let mut vm = frame_fixture(LayoutPolicy::Lazy, 320, 100);
    assert_eq!(
        vm.eval("frame.offsetWidth; child.innerWidth").unwrap(),
        "320"
    );
    let frame = vm.element_handle_by_id_for_test("frame").unwrap();
    assert!(vm._context_host.borrow().frame_viewport(frame).is_some());
    let builds = vm.layout_pass_observability_for_test().1;
    assert_eq!(
        vm.eval("frame.style.width='400px'; child.document.open(); child.document.close(); child.innerWidth")
            .unwrap(),
        "320"
    );
    assert_eq!(
        vm.eval("globalThis.detachedFrame=frame; detachedFrame.remove(); detachedFrame.contentWindow === null").unwrap(),
        "true"
    );
    assert!(vm._context_host.borrow().frame_viewport(frame).is_none());
    assert_eq!(
        vm.eval("document.body.append(detachedFrame); JSON.stringify([detachedFrame.contentWindow === child, detachedFrame.contentWindow.innerWidth])").unwrap(),
        "[false,320]"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("detachedFrame.contentWindow.innerWidth").unwrap(),
        "400"
    );
    assert_eq!(vm.layout_pass_observability_for_test().1, builds + 1);
}

#[test]
fn realtime_layout_zero_sized_frame_preserves_fixed_and_percentage_metrics() {
    // Chromium 145, child root overflow:hidden: an empty viewport clips
    // painting/hit testing, while descendants still have layout boxes.
    for (width, height) in [(0, 0), (0, 100), (320, 0)] {
        let mut vm = frame_fixture(LayoutPolicy::Realtime, width, height);
        let before = vm.layout_pass_observability_for_test().1;
        let read = "JSON.stringify([fixed.offsetWidth,fixed.offsetHeight,\
            fixed.getBoundingClientRect().width,percent.offsetWidth,\
            child.innerWidth,child.innerHeight,getComputedStyle(percent).width,\
            child.document.elementFromPoint(1,1)])";
        let expected = format!(
            "[100,30,100,{},{width},{height},\"{}px\",null]",
            width / 2,
            width / 2
        );
        assert_eq!(
            vm.eval(read).unwrap(),
            expected,
            "viewport {width}x{height}"
        );
        assert_eq!(vm.eval(read).unwrap(), expected);
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        assert_eq!(
            vm.layout_pass_observability_for_test()
                .3
                .unwrap()
                .paint_operation_count,
            0
        );
    }
}

#[test]
fn realtime_layout_nested_zero_frame_coverage_survives_screen_capture() {
    let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
    vm.eval(
        "const inner=child.document.createElement('iframe');\
         inner.style.cssText='width:0;height:0;border:0';child.document.body.append(inner);\
         globalThis.nested=inner.contentWindow;nested.document.open();\
         nested.document.write('<!doctype html><html style=overflow:hidden><body style=margin:0><div id=target style=width:100px;height:30px></div>');\
         nested.document.close();globalThis.target=nested.document.getElementById('target')",
    ).unwrap();
    let viewport = {
        let host = vm._context_host.borrow();
        host.layout_viewport_for_document(host.document_handle())
    };
    let before = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    vm.screenshot_layout_snapshot(viewport).unwrap().unwrap();
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
    assert_eq!(vm.eval("String(target.offsetWidth)").unwrap(), "100");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
}

#[test]
fn realtime_layout_zero_frame_resize_and_display_none_have_distinct_results() {
    let mut vm = frame_fixture(LayoutPolicy::Realtime, 0, 0);
    let read = "JSON.stringify([fixed.offsetWidth,percent.offsetWidth,getComputedStyle(fixed).width,getComputedStyle(percent).width])";
    assert_eq!(vm.eval(read).unwrap(), "[100,0,\"100px\",\"0px\"]");
    vm.eval("frame.style.width='320px';frame.style.height='100px'")
        .unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[100,160,\"100px\",\"160px\"]");
    vm.eval("frame.style.display='none'").unwrap();
    let hidden_geometry = "JSON.stringify([fixed.offsetWidth,percent.offsetWidth])";
    assert_eq!(vm.eval(hidden_geometry).unwrap(), "[0,0]");
    let before = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval(hidden_geometry).unwrap(), "[0,0]");
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
    vm.eval("frame.style.display='block'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[100,160,\"100px\",\"160px\"]");
}

#[test]
fn legacy_layout_keeps_its_existing_zero_frame_coverage() {
    let mut vm = frame_fixture(LayoutPolicy::Lazy, 0, 0);
    let before = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval("String(fixed.offsetWidth)").unwrap(), "0");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
    assert_eq!(vm.eval("String(fixed.offsetWidth)").unwrap(), "0");
    assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
}

#[test]
fn realtime_hidden_frame_cssom_keeps_computed_values_until_the_frame_retires() {
    let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
    vm.eval(
        "percent.style.cssText='width:50%;height:50%;margin-left:10%;padding-top:5%;position:relative;left:10%;font-size:20px;line-height:2';\
         child.document.body.style.height='100px';\
         globalThis.retained=child.getComputedStyle(percent);\
         globalThis.properties=['width','height','margin-left','left','line-height'];\
         globalThis.readStyle=()=>JSON.stringify([\
           properties.map(p=>retained.getPropertyValue(p)),\
           properties.map(p=>getComputedStyle(percent).getPropertyValue(p))]);\
         globalThis.readShape=()=>JSON.stringify([\
           retained.length === getComputedStyle(document.body).length, retained.item(0),\
           0 in retained, child.getComputedStyle(fixed).width]);\
         globalThis.readHiddenPadding=()=>retained.paddingTop",
    )
    .unwrap();
    // Values below were measured in Chromium 158.0.0.0 with the same fixture.
    let visible = "[[\"160px\",\"50px\",\"32px\",\"32px\",\"40px\"],[\"160px\",\"50px\",\"32px\",\"32px\",\"40px\"]]";
    let visible_shape = r#"[true,"accent-color",true,"100px"]"#;
    assert_eq!(vm.eval("readStyle()").unwrap(), visible);
    assert_eq!(vm.eval("readShape()").unwrap(), visible_shape);
    vm.eval("frame.style.display='none'").unwrap();
    // A hidden frame has no layout: Chromium serves computed values, not used ones.
    let hidden =
        "[[\"50%\",\"50%\",\"10%\",\"10%\",\"40px\"],[\"50%\",\"50%\",\"10%\",\"10%\",\"40px\"]]";
    let hidden_shape = r#"[true,"accent-color",true,"100px"]"#;
    assert_eq!(vm.eval("readStyle()").unwrap(), hidden);
    assert_eq!(vm.eval("readShape()").unwrap(), hidden_shape);
    assert_eq!(vm.eval("readHiddenPadding()").unwrap(), "5%");
    assert_eq!(vm.eval("String(percent.offsetWidth)").unwrap(), "0");
    let before = vm.layout_pass_observability_for_test().1;
    assert_eq!(vm.eval("readStyle()").unwrap(), hidden);
    assert_eq!(vm.layout_pass_observability_for_test().1, before);
    vm.eval("frame.style.display='block'").unwrap();
    assert_eq!(vm.eval("readStyle()").unwrap(), visible);
    assert_eq!(vm.eval("readShape()").unwrap(), visible_shape);
    vm.eval("document.body.style.display='none'").unwrap();
    assert_eq!(vm.eval("readStyle()").unwrap(), hidden);
    assert_eq!(vm.eval("readShape()").unwrap(), hidden_shape);
    assert_eq!(vm.eval("readHiddenPadding()").unwrap(), "5%");
    vm.eval("document.body.style.display=''").unwrap();
    assert_eq!(vm.eval("readStyle()").unwrap(), visible);
    vm.eval("frame.remove()").unwrap();
    // The retired Document is no longer active, so every declaration reads empty.
    let retired = "[[\"\",\"\",\"\",\"\",\"\"],[\"\",\"\",\"\",\"\",\"\"]]";
    assert_eq!(vm.eval("readStyle()").unwrap(), retired);
    assert_eq!(vm.eval("readShape()").unwrap(), r#"[false,"",false,""]"#);
    assert_eq!(vm.eval("readHiddenPadding()").unwrap(), "");
}

#[test]
fn realtime_held_computed_style_follows_slot_assignment_across_sibling_documents() {
    let mut vm = new_parsed_test_vm("https://frame-adoption.test/", "<!doctype html><body>");
    vm.set_layout_policy(LayoutPolicy::Realtime);
    let result = vm
        .eval(
            r#"
(() => {
  const makeFrame = name => {
    const frame = document.body.appendChild(document.createElement('iframe'));
    const body = frame.contentDocument.body;
    body.attachShadow({mode: 'open'}).innerHTML = '<slot name="' + name + '"></slot>';
    return body;
  };
  const first = makeFrame('other');
  const second = makeFrame('visible');
  const item = first.ownerDocument.createElement('div');
  item.slot = 'visible';
  item.style.color = 'rgb(1, 2, 3)';
  first.appendChild(item);
  const held = getComputedStyle(item);
  const before = held.color;
  second.appendChild(item);
  const after = held.color;
  const fresh = getComputedStyle(item).color;
  const count = held.length;
  item.style.setProperty('--from-child', '1');
  if (held.length !== count + 1 || held.length !== getComputedStyle(item).length)
    return 'stale property count';
  first.appendChild(item);
  return [before, after, fresh, held.color].join('|');
})()
"#,
        )
        .expect("adopt an element with a live computed style");
    assert_eq!(result, "|rgb(1, 2, 3)|rgb(1, 2, 3)|");
}

#[test]
fn realtime_frame_unassigned_host_children_read_empty_styles_in_rendered_and_hidden_frames() {
    let mut vm = new_parsed_test_vm(
        "https://realtime-frame.test/",
        "<!doctype html><body style=margin:0>",
    );
    vm.set_layout_policy(LayoutPolicy::Realtime);
    // Shapes below were measured in Chromium 158.0.0.0 with the same fixture.
    // A light child that no slot claims is outside the flat tree: its values
    // read empty while the property names stay, rendered frame or not.
    vm.eval(
        r#"
globalThis.probeFrame = hidden => {
  const frame = document.createElement('iframe');
  frame.style.cssText = 'width:320px;height:100px;border:0';
  document.body.appendChild(frame);
  const child = frame.contentWindow;
  const frameBody = child.document.body;
  const bodyRoot = frameBody.attachShadow({mode: 'closed'});
  bodyRoot.innerHTML = '<style>span { color: rgb(4,5,6) }</style><div><slot name=named></slot></div>';
  const make = (tag, style) => {
    const node = child.document.createElement(tag);
    if (style) node.style.cssText = style;
    return node;
  };
  const assigned = make('section', 'color: rgb(7,8,9)');
  assigned.slot = 'named';
  frameBody.appendChild(assigned);
  const unassigned = make('div');
  frameBody.appendChild(unassigned);
  const inner = make('span', 'color: rgb(1,2,3)');
  unassigned.appendChild(inner);
  const nestedHost = make('div');
  frameBody.appendChild(nestedHost);
  const nestedRoot = nestedHost.attachShadow({mode: 'open'});
  const nestedSpan = make('span', 'color: rgb(1,2,3)');
  nestedRoot.appendChild(nestedSpan);
  const detached = make('span', 'color: rgb(1,2,3)');
  if (hidden) frame.style.display = 'none';
  const base = child.getComputedStyle(assigned);
  const shape = node => {
    const own = child.getComputedStyle(node);
    return JSON.stringify([node.isConnected, own.length === base.length, own[0] === base[0],
      own.item(1) === base.item(1), 0 in own, own.color, own.display,
      own.getPropertyValue('color'), getComputedStyle(node) === own ? 'same' : 'other realm',
      getComputedStyle(node).color]);
  };
  const result = {};
  for (const [name, node] of Object.entries(
       {assigned, unassigned, inner, nestedHost, nestedSpan, detached})) {
    result[name] = shape(node);
  }
  frame.remove();
  return result;
};
globalThis.__frameGate = probeFrame(false);
globalThis.__hiddenFrameGate = probeFrame(true);
globalThis.__claimsSlot = () => {
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const body = frame.contentWindow.document.body;
  const root = body.attachShadow({mode: 'closed'});
  const light = frame.contentWindow.document.createElement('div');
  light.style.color = 'rgb(1,2,3)';
  body.appendChild(light);
  const style = frame.contentWindow.getComputedStyle(light);
  const before = style.color;
  root.appendChild(frame.contentWindow.document.createElement('slot'));
  const claimed = style.color;
  root.firstChild.remove();
  return JSON.stringify([before, claimed, style.color]);
};
"#,
    )
    .unwrap();
    let expected = |name: &str| match name {
        "assigned" => {
            r#"[true,true,true,true,true,"rgb(7, 8, 9)","block","rgb(7, 8, 9)","other realm","rgb(7, 8, 9)"]"#
        }
        "detached" => r#"[false,false,false,false,false,"","","","other realm",""]"#,
        _ => r#"[true,true,true,true,true,"","","","other realm",""]"#,
    };
    for container in ["__frameGate", "__hiddenFrameGate"] {
        for name in [
            "assigned",
            "unassigned",
            "inner",
            "nestedHost",
            "nestedSpan",
            "detached",
        ] {
            assert_eq!(
                vm.eval(&format!(r#"{container}["{name}"]"#)).unwrap(),
                expected(name),
                "{container} {name}"
            );
        }
    }
    // A retained declaration follows slot changes: claiming the child restores
    // its values, and dropping the slot empties it again.
    assert_eq!(
        vm.eval("__claimsSlot()").unwrap(),
        r#"["","rgb(1, 2, 3)",""]"#
    );
}

#[test]
fn realtime_hidden_frame_inserted_after_layout_starts_with_an_empty_viewport() {
    let mut vm = new_parsed_test_vm("https://realtime-frame.test/", "<!doctype html><body>");
    vm.set_layout_policy(LayoutPolicy::Realtime);
    vm.eval("document.body.getBoundingClientRect()").unwrap();
    let result = vm
        .eval(
            r#"
        (() => {
            const frame = document.createElement('iframe');
            frame.style.cssText = 'display:none;width:320px;height:110px;border:0';
            document.body.appendChild(frame);
            const child = frame.contentWindow;
            const visible = child.matchMedia('(min-width: 1px)');
            const read = () => [child.innerWidth, child.innerHeight, visible.matches];
            const sizes = [read()];
            frame.style.display = 'block';
            sizes.push(read());
            frame.style.display = 'none';
            sizes.push(read());
            frame.remove();
            document.body.getBoundingClientRect();
            document.body.appendChild(frame);
            sizes.push([frame.contentWindow.innerWidth, frame.contentWindow.innerHeight,
                        frame.contentWindow.matchMedia('(min-width: 1px)').matches]);
            return JSON.stringify(sizes);
        })()
        "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[[0,0,false],[320,110,true],[320,110,true],[0,0,false]]"
    );
}

#[test]
fn realtime_child_window_reads_refresh_then_preserve_hidden_viewports() {
    let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
    vm.eval("frame.style.display='none'").unwrap();
    let read = "JSON.stringify([child.innerWidth,child.innerHeight])";
    assert_eq!(vm.eval(read).unwrap(), "[0,0]");
    vm.eval("frame.style.display='block'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[320,100]");
    vm.eval("frame.style.display='none';frame.style.width='360px';frame.style.height='120px'")
        .unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[320,100]");
    vm.eval("frame.style.display='block'").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[360,120]");
    vm.eval("document.body.style.display='none';frame.style.width='400px'")
        .unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[360,120]");
    vm.eval("frame.remove()").unwrap();
    assert_eq!(vm.eval(read).unwrap(), "[0,0]");
}

#[test]
fn legacy_hidden_frame_cssom_keeps_its_existing_empty_declaration() {
    for policy in [LayoutPolicy::Mock, LayoutPolicy::Lazy] {
        let mut vm = frame_fixture(policy, 320, 100);
        vm.eval("globalThis.retained=getComputedStyle(fixed);frame.style.display='none'")
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([retained.width,getComputedStyle(fixed).width])")
                .unwrap(),
            "[\"\",\"\"]"
        );
    }
}

#[test]
fn realtime_required_frame_depth_fails_instead_of_publishing_missing_geometry() {
    // Exercise the layout depth limit on the renderer's native stack budget.
    std::thread::Builder::new()
        .name("realtime-frame-depth".to_owned())
        .stack_size(crate::render_runtime::RENDER_RUNTIME_STACK_SIZE_BYTES)
        .spawn(|| {
            let mut vm = frame_fixture(LayoutPolicy::Realtime, 320, 100);
            vm.eval(
                "let parent=child;\
                 for(let i=0;i<33;i++){\
                   const nested=parent.document.createElement('iframe');\
                   nested.style.cssText='width:320px;height:100px;border:0';\
                   parent.document.body.append(nested);parent=nested.contentWindow;\
                   parent.document.open();parent.document.write('<!doctype html><body><div id=deep style=width:100px></div>');parent.document.close();\
                 }\
                 globalThis.deep=parent.document.getElementById('deep')",
            ).unwrap();
            let before = vm.layout_pass_observability_for_test().1;
            let error = vm.eval("deep.offsetWidth").unwrap_err();
            assert!(error.to_string().contains("required Document"), "{error}");
            assert_eq!(vm.layout_pass_observability_for_test().1, before);
            vm.eval("frame.style.display='none'").unwrap();
            assert_eq!(vm.eval("String(deep.offsetWidth)").unwrap(), "0");
        })
        .expect("frame-depth test thread should spawn")
        .join()
        .expect("frame-depth test thread should finish");
}
