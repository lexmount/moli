use super::*;

#[test]
fn element_scroll_into_view_surface_is_available() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const div = document.createElement("div");
              return JSON.stringify({
                instanceType: typeof div.scrollIntoView,
                protoType: typeof Element.prototype.scrollIntoView,
                inElement: "scrollIntoView" in div,
                ownProperty: Object.prototype.hasOwnProperty.call(div, "scrollIntoView"),
                returnsPromise: div.scrollIntoView({ block: "center" }) instanceof Promise,
                protoEnumerable: Object.prototype.propertyIsEnumerable.call(Element.prototype, "scrollIntoView")
              });
            })()
            "#,
        )
        .expect("element scrollIntoView probe should evaluate");

    assert_eq!(
        result,
        r#"{"instanceType":"function","protoType":"function","inElement":true,"ownProperty":false,"returnsPromise":true,"protoEnumerable":true}"#
    );
}
#[cfg(feature = "devtools")]
#[test]
fn wheel_default_action_scrolls_unless_canceled() {
    let mut vm = new_storage_test_vm("https://wheel-default-scroll.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML =
            '<div style="height: 500px"></div>' +
            '<div id="marker" style="height: 20px"></div>' +
            '<div style="height: 2500px"></div>';
          window.__wheelDeltas = [];
          window.addEventListener("wheel", event => {
            window.__wheelDeltas.push(event.deltaY);
          }, { capture: true });
        })()
        "#,
    )
    .expect("wheel fixture should initialize");
    publish_layout_for_test(&mut vm);

    let before = vm
        .eval("document.getElementById('marker').getBoundingClientRect().top")
        .expect("initial marker geometry should evaluate")
        .parse::<f64>()
        .expect("initial marker top should be numeric");
    let outcome = vm
        .dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 120.0)
        .expect("wheel input should dispatch");
    assert!(outcome.handled);

    // Publish the scrolled geometry before checking its rendered position.
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"
            JSON.stringify({
              scrollY,
              scrollingElementScrollTop: document.scrollingElement.scrollTop,
              markerTop: document.getElementById("marker").getBoundingClientRect().top,
              wheelDeltas: window.__wheelDeltas
            })
            "#,
        )
        .expect("post-wheel geometry should evaluate");
    let result: serde_json::Value =
        serde_json::from_str(&result).expect("post-wheel result should be JSON");
    assert_eq!(result["scrollY"], 120.0);
    assert_eq!(result["scrollingElementScrollTop"], 120.0);
    assert_eq!(result["markerTop"], before - 120.0);
    assert_eq!(result["wheelDeltas"], serde_json::json!([120]));

    vm.eval(
        r#"
        window.addEventListener("wheel", event => event.preventDefault(), {
          capture: true,
          passive: false
        })
        "#,
    )
    .expect("wheel cancellation listener should install");
    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 80.0)
        .expect("canceled wheel input should dispatch");
    assert_eq!(
        vm.eval("String(scrollY)")
            .expect("canceled wheel scroll position should evaluate"),
        "120"
    );
}
#[test]
fn intersection_checks_after_scroll_reuse_geometry_until_fresh_paint() {
    let mut vm = new_storage_test_vm("https://scroll-intersection-observer.test/");
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }))
    .expect("intersection observer viewport should match the layout fixture");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML =
            '<div style="height: 800px"></div>' +
            '<div id="lazy-target" style="height: 20px"></div>' +
            '<div style="height: 1000px"></div>';
        })()
        "#,
    )
    .expect("intersection scroll fixture should initialize");
    publish_layout_for_test(&mut vm);

    vm.eval(
        r#"
        (() => {
          window.__intersectionStates = [];
          window.__intersectionObserver = new IntersectionObserver(entries => {
            window.__intersectionStates.push(entries[0].isIntersecting);
          });
          window.__intersectionObserver.observe(
            document.getElementById("lazy-target")
          );
        })()
        "#,
    )
    .expect("intersection observer should register");
    assert_eq!(
        vm.eval("JSON.stringify(window.__intersectionStates)")
            .expect("initial intersection state should flush"),
        "[false]"
    );

    let mut previous = "[false]";
    for (scroll_y, reason, expected) in [
        (
            400,
            moli_layout::LayoutFlushReason::Screenshot,
            "[false,true]",
        ),
        (
            0,
            moli_layout::LayoutFlushReason::Screencast,
            "[false,true,false]",
        ),
    ] {
        let passes_before = vm.layout_pass_observability_for_test().1;
        vm.eval(&format!("window.scrollTo(0, {scroll_y})"))
            .expect("window scroll should evaluate");
        assert_eq!(
            vm.eval("JSON.stringify(window.__intersectionStates)")
                .expect("scroll should retain the published intersection geometry"),
            previous
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, passes_before);
        vm.paint_layout_snapshot(
            moli_layout::PaintViewport::new(800, 600, 1.0),
            reason,
            crate::native_bridge::LayoutPublicationRequest::Screen,
        )
        .expect("fresh paint publishes the scrolled geometry")
        .expect("document layout");
        vm.eval("void 0")
            .expect("complete the turn and deliver queued observers");
        assert_eq!(
            vm.eval("JSON.stringify(window.__intersectionStates)")
                .expect("publication should queue observer delivery without another mutation"),
            expected
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, passes_before + 1);
        previous = expected;
    }
}
#[cfg(feature = "devtools")]
#[test]
fn wheel_default_action_scrolls_the_innermost_container_then_chains_to_the_root() {
    let mut vm = new_storage_test_vm("https://wheel-scroll-chain.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML =
            '<div id="scroller" style="width: 200px; height: 100px; overflow: auto">' +
              '<div style="width: 500px; height: 500px"></div>' +
            '</div>' +
            '<div style="width: 2000px; height: 2000px"></div>';
        })()
        "#,
    )
    .expect("nested wheel fixture should initialize");
    publish_layout_for_test(&mut vm);

    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 35.0, 60.0)
        .expect("nested wheel input should dispatch");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            "JSON.stringify([document.getElementById('scroller').scrollLeft, document.getElementById('scroller').scrollTop, window.scrollX, window.scrollY])"
        )
            .expect("nested wheel positions should evaluate"),
        "[35,60,0,0]"
    );

    vm.eval(
        "document.getElementById('scroller').scrollTo(document.getElementById('scroller').scrollWidth, document.getElementById('scroller').scrollHeight)"
    )
    .expect("nested scroller should move to its boundary");
    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 25.0, 40.0)
        .expect("chained wheel input should dispatch");
    assert_eq!(
        vm.eval("JSON.stringify([window.scrollX, window.scrollY])")
            .expect("root chained scroll position should evaluate"),
        "[25,40]"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn wheel_input_stays_in_a_child_viewport_with_an_inert_root() {
    let mut vm = new_storage_html_test_vm("https://inert-child-wheel.test/");
    vm.eval(r#"
        document.body.style.cssText = 'margin:0;min-height:1200px';
        const frame = document.createElement('iframe');
        frame.style.cssText = 'position:absolute;left:70px;top:40px;width:350px;height:250px;border:0';
        document.body.appendChild(frame);
        const child = frame.contentWindow;
        child.document.body.style.cssText = 'margin:0;min-height:1200px';
        window.wheelEvents = [];
        window.addEventListener('wheel', () => wheelEvents.push('parent'));
        child.addEventListener('wheel', event => wheelEvents.push([event.clientX, event.clientY]));
    "#).unwrap();
    publish_layout_for_test(&mut vm);

    vm.eval("child.document.documentElement.inert = true")
        .unwrap();
    vm.dispatch_mouse_event_at_point(115.0, 100.0, "wheel", -1, Some(0), 0.0, 140.0)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([scrollY, child.scrollY, wheelEvents])")
            .unwrap(),
        "[0,140,[[45,60]]]",
    );
}

#[cfg(feature = "devtools")]
#[test]
fn overlay_scrollbars_preserve_layout_and_route_thumb_and_track_events() {
    let mut vm = new_storage_test_vm("https://overlay-scrollbar-input.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <div id="scroller" style="width:200px;height:100px;overflow:auto;scrollbar-color:red blue">
              <div style="width:400px;height:300px"></div>
            </div>
            <div id="thin" style="width:200px;height:100px;overflow:scroll;scrollbar-width:thin">
              <div style="width:400px;height:300px"></div>
            </div>
            <div id="none" style="width:200px;height:100px;overflow:scroll;scrollbar-width:none">
              <div style="width:400px;height:300px"></div>
            </div>
            <div id="stable" style="width:200px;height:100px;overflow:auto;scrollbar-gutter:stable">
              <div style="height:20px"></div>
            </div>
            <div id="both" style="width:200px;height:100px;overflow:auto;scrollbar-gutter:stable both-edges">
              <div style="height:20px"></div>
            </div>
            <div id="feedback" style="width:200px;height:100px;overflow:auto">
              <div style="width:200px;height:200px"></div>
            </div>
            <div id="rtl" style="width:200px;height:100px;overflow:auto;direction:rtl;scrollbar-color:red blue">
              <div style="width:400px;height:300px"></div>
            </div>`;
          window.__scrollbarDomEvents = [];
          for (const name of ["pointerdown", "pointermove", "pointerup", "mousedown", "mousemove", "mouseup", "click"]) {
            document.addEventListener(name, () => window.__scrollbarDomEvents.push(name), true);
          }
        })()
        "#,
    )
    .expect("scrollbar fixture should initialize");
    publish_layout_for_test(&mut vm);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify([
              scroller.clientWidth, scroller.clientHeight,
              thin.clientWidth, thin.clientHeight,
              none.clientWidth, none.clientHeight,
              scroller.scrollWidth, scroller.scrollHeight,
              stable.clientWidth, stable.clientLeft, stable.firstElementChild.offsetWidth,
              Math.round(stable.firstElementChild.getBoundingClientRect().left),
              both.clientWidth, both.clientLeft, both.firstElementChild.offsetWidth,
              Math.round(both.firstElementChild.getBoundingClientRect().left),
              feedback.clientWidth, feedback.clientHeight,
              rtl.clientWidth, rtl.clientLeft, rtl.scrollWidth, rtl.scrollLeft
            ])"#,
        )
        .expect("overlay scrollbar metrics should evaluate"),
        "[200,100,200,100,200,100,400,300,200,0,200,0,200,0,200,0,200,100,200,0,400,0]"
    );

    vm.dispatch_mouse_event_at_point(196.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("vertical thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(196.0, 40.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("vertical thumb drag should dispatch");
    vm.dispatch_mouse_event_at_point(196.0, 40.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("vertical thumb release should dispatch");

    vm.dispatch_mouse_event_at_point(50.0, 96.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("horizontal thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(90.0, 96.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("horizontal thumb drag should dispatch");
    vm.dispatch_mouse_event_at_point(90.0, 96.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("horizontal thumb release should dispatch");

    publish_layout_for_test(&mut vm);
    let before_track = vm
        .eval("scroller.scrollTop")
        .expect("pre-control scrollTop should evaluate")
        .parse::<f64>()
        .expect("pre-control scrollTop should be numeric");
    vm.dispatch_mouse_event_at_point(196.0, 75.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("forward track press should dispatch");
    vm.dispatch_mouse_event_at_point(196.0, 75.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("forward track release should dispatch");
    publish_layout_for_test(&mut vm);
    let after_track = vm
        .eval("scroller.scrollTop")
        .expect("track scrollTop should evaluate")
        .parse::<f64>()
        .expect("track scrollTop should be numeric");
    assert!((after_track - (before_track + 92.0 * 0.875)).abs() < 0.01);

    let result = vm
        .eval(
            r#"JSON.stringify({
              left: scroller.scrollLeft,
              top: scroller.scrollTop,
              events: window.__scrollbarDomEvents
            })"#,
        )
        .expect("post-drag scroll state should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).expect("scroll result JSON");
    assert!(result["left"].as_f64().is_some_and(|value| value > 50.0));
    assert!(result["top"].as_f64().is_some_and(|value| value > 100.0));
    assert_eq!(result["events"], serde_json::json!([]));
}
#[cfg(feature = "devtools")]
#[test]
fn viewport_scrollbar_drag_works_with_an_inert_document_root() {
    let mut vm = new_rendered_test_vm(
        "https://inert-viewport-scrollbar.test/",
        r#"<!doctype html><style>body { margin: 0; }</style>
        <dialog>modal</dialog><div style="height: 200vh"></div>"#,
    );

    for (setup, publish_layout) in [
        ("document.documentElement.inert = true", false),
        (
            "window.scrollTo(0, 0); document.documentElement.inert = false; document.querySelector('dialog').showModal()",
            true,
        ),
    ] {
        vm.eval(setup).expect("document root should become inert");
        if publish_layout {
            publish_layout_for_test(&mut vm);
        }
        let x = vm
            .eval("document.documentElement.clientWidth - 4")
            .expect("viewport scrollbar position should evaluate")
            .parse::<f64>()
            .expect("viewport scrollbar position should be numeric");
        assert_eq!(vm.eval("window.scrollY").unwrap(), "0");

        vm.dispatch_mouse_event_at_point(x, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
            .expect("viewport thumb press should dispatch");
        vm.dispatch_mouse_event_at_point(x, 150.0, "mousemove", -1, Some(1), 0.0, 0.0)
            .expect("viewport thumb drag should dispatch");
        vm.dispatch_mouse_event_at_point(x, 150.0, "mouseup", 0, Some(0), 0.0, 0.0)
            .expect("viewport thumb release should dispatch");

        assert_eq!(vm.eval("window.scrollY > 0").unwrap(), "true", "{setup}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn painted_overlay_occludes_scrollbar_and_transparent_edges_pass_through() {
    let mut vm = new_storage_test_vm("https://painted-scrollbar-surface.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <div id="scroller" style="position:absolute;left:20px;top:20px;width:200px;height:100px;overflow:scroll">
              <div id="content" style="width:400px;height:300px"></div>
            </div>
            <div id="overlay" style="position:absolute;left:200px;top:20px;width:40px;height:100px;z-index:10"></div>`;
          window.__paintedSurfaceEvents = [];
          for (const name of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) {
            document.addEventListener(name, event => {
              window.__paintedSurfaceEvents.push(`${name}:${event.target.id || event.target.localName}`);
            }, true);
          }
        })()
        "#,
    )
    .expect("painted surface fixture should initialize");
    publish_layout_for_test(&mut vm);
    vm.eval("scroller.scrollTop = 80")
        .expect("scroller should move before the overlay probe");
    publish_layout_for_test(&mut vm);

    vm.dispatch_mouse_event_at_point(216.0, 60.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("overlay press should dispatch");
    vm.dispatch_mouse_event_at_point(216.0, 60.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("overlay release should dispatch");
    assert_eq!(
        vm.eval("JSON.stringify([scroller.scrollTop, __paintedSurfaceEvents])")
            .expect("overlay result should evaluate"),
        r#"[80,["pointerdown:overlay","mousedown:overlay","pointerup:overlay","mouseup:overlay","click:overlay"]]"#,
        "a higher painted sibling must occlude the scrollbar beneath it"
    );

    vm.eval(
        r#"
        overlay.style.display = "none";
        window.__paintedSurfaceEvents.length = 0;
        "#,
    )
    .expect("overlay should be removed before the corner probe");
    publish_layout_for_test(&mut vm);
    for y in [100.0, 116.0] {
        let control = vm
            ._context_host
            .borrow()
            .with_latest_layout_tree_for_document(vm.document_runtime.document_handle(), |tree| {
                tree.scrollbar_hit_test(moli_layout::LayoutPoint::new(216.0, y))
            })
            .flatten();
        assert!(control.is_none(), "transparent edge at {y}");
        vm.dispatch_mouse_event_at_point(216.0, f64::from(y), "mousedown", 0, Some(1), 0.0, 0.0)
            .expect("overlay track press should dispatch to the page");
        vm.dispatch_mouse_event_at_point(216.0, f64::from(y), "mouseup", 0, Some(0), 0.0, 0.0)
            .expect("overlay track release should dispatch to the page");
    }
    assert_eq!(
        vm.eval("JSON.stringify([scroller.scrollTop, __paintedSurfaceEvents.filter(event => event.startsWith('click:'))])")
            .expect("transparent edge result should evaluate"),
        r#"[80,["click:content","click:content"]]"#,
    );
}
#[test]
fn cold_geometry_entries_share_one_layout_and_do_not_rebuild_for_missing_boxes() {
    for query in [
        "target.clientWidth",
        "target.getBoundingClientRect().width",
        "target.getClientRects()[0].width",
        "range.getBoundingClientRect().width",
        "document.elementFromPoint(30, 30) === target ? 100 : -1",
    ] {
        let mut vm = new_parsed_test_vm(
            "https://initial-geometry.test/",
            "<!doctype html><div id=target style='position:absolute;left:20px;top:20px;width:100px;height:80px'></div><div id=hidden style='display:none'></div>",
        );
        vm.eval("globalThis.range=document.createRange();range.selectNode(target)")
            .unwrap();
        let before = vm.layout_pass_observability_for_test().1;
        assert_eq!(vm.eval(query).unwrap(), "100", "{query}");
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        vm.eval("target.style.width='200px';const added=document.createElement('div');added.id='added';added.style.width='50px';document.body.appendChild(added)").unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([target.clientWidth,hidden.clientWidth,added.clientWidth])")
                .unwrap(),
            "[100,0,0]"
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 1);
        publish_layout_for_test(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify([target.clientWidth,hidden.clientWidth,added.clientWidth])")
                .unwrap(),
            "[200,0,50]"
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, before + 2);
    }
}
#[test]
fn document_client_size_initializes_layout_once_and_reuses_it_until_capture() {
    let mut vm = new_parsed_test_vm(
        "https://document-client-viewport.test/",
        "<!doctype html><style>html,body{margin:0}main{width:80px;height:900px}</style><main></main>",
    );
    let initial_passes = vm.layout_pass_observability_for_test().1;
    let query = r#"JSON.stringify([
        document.documentElement.clientWidth, document.documentElement.clientHeight,
        document.documentElement.offsetWidth, document.documentElement.scrollHeight,
        document.body.clientWidth, document.querySelector('main').clientHeight,
        document.querySelector('main').getBoundingClientRect().width
    ])"#;
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 480,
        inner_height: 360,
        device_pixel_ratio: 2.0,
        ..Default::default()
    }))
    .unwrap();
    let published = vm.eval(query).unwrap();
    assert_eq!(
        vm.layout_pass_observability_for_test().1,
        initial_passes + 1
    );
    let published_metrics: serde_json::Value = serde_json::from_str(&published).unwrap();
    assert_eq!(published_metrics[0], 480);
    assert_eq!(published_metrics[1], 360);
    assert_eq!(published_metrics[3], 900);
    assert_eq!(published_metrics[6], 80);
    let published_passes = vm.layout_pass_observability_for_test().1;

    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 640,
        inner_height: 480,
        ..Default::default()
    }))
    .unwrap();
    assert_eq!(vm.eval(query).unwrap(), published);
    assert_eq!(vm.layout_pass_observability_for_test().1, published_passes);

    vm.eval("document.documentElement.style.display = 'none'")
        .unwrap();
    publish_layout_for_test(&mut vm);
    assert_eq!(vm.eval(query).unwrap(), "[0,0,0,0,0,0,0]");
}
#[cfg(feature = "devtools")]
#[test]
fn body_overflow_defines_viewport_scrolling_with_overlay_controls() {
    let mut vm = new_storage_test_vm("https://viewport-overflow-policy.test/");
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        outer_width: 800,
        outer_height: 600,
        device_pixel_ratio: 1.0,
        screen_width: 800,
        screen_height: 600,
        screen_avail_width: 800,
        screen_avail_height: 600,

        ..Default::default()
    }))
    .expect("viewport overflow surface should update");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.cssText = "margin:0;overflow:visible";
          document.body.style.cssText = "margin:0;overflow:hidden";
          document.body.innerHTML = '<main id="content" style="height:1200px"></main>';
        })()
        "#,
    )
    .expect("viewport overflow fixture should initialize");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            "JSON.stringify([document.documentElement.clientWidth, document.documentElement.scrollHeight, scrollY])"
        )
        .expect("hidden viewport metrics should evaluate"),
        "[800,1200,0]"
    );

    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 80.0)
        .expect("hidden viewport wheel should dispatch without scrolling");
    assert_eq!(
        vm.eval("String(scrollY)")
            .expect("hidden viewport wheel result should evaluate"),
        "0"
    );
    vm.eval("scrollTo(0, 100)")
        .expect("hidden viewport should remain script-scrollable");
    assert_eq!(
        vm.eval("String(scrollY)")
            .expect("hidden programmatic scroll should evaluate"),
        "100"
    );

    vm.eval("document.body.style.overflow = 'auto'; scrollTo(0, 0)")
        .expect("body auto should become the viewport policy");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("String(document.documentElement.clientWidth)")
            .expect("auto viewport width should evaluate"),
        "800"
    );
    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 80.0)
        .expect("auto viewport wheel should scroll");
    assert_eq!(
        vm.eval("String(scrollY)")
            .expect("auto viewport wheel result should evaluate"),
        "80"
    );

    vm.eval("document.body.style.overflow = 'clip'")
        .expect("body clip should become hidden at the viewport boundary");
    publish_layout_for_test(&mut vm);
    vm.eval("scrollTo(0, 100)")
        .expect("clip-derived viewport should remain script-scrollable");
    vm.dispatch_mouse_event_at_point(10.0, 10.0, "wheel", -1, Some(0), 0.0, 80.0)
        .expect("clip-derived viewport wheel should not scroll");
    assert_eq!(
        vm.eval("JSON.stringify([document.documentElement.clientWidth, scrollY])")
            .expect("clip-derived viewport result should evaluate"),
        "[800,100]"
    );

    vm.eval(
        r#"
        document.documentElement.style.cssText =
          "margin:0;overflow:visible;scrollbar-gutter:stable";
        document.body.style.cssText = "margin:0;overflow:visible";
        document.body.innerHTML = "";
        "#,
    )
    .expect("stable viewport gutter fixture should initialize");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify((() => {
              const html = document.documentElement.getBoundingClientRect();
              const body = document.body.getBoundingClientRect();
              return [document.documentElement.clientWidth, html.x, html.width, body.x, body.width];
            })())
            "#,
        )
        .expect("default-visible stable viewport gutter should evaluate"),
        "[800,0,800,0,800]"
    );

    vm.eval("document.documentElement.style.scrollbarGutter = 'stable both-edges'")
        .expect("both-edge stable gutter should apply");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify((() => {
              const html = document.documentElement.getBoundingClientRect();
              const body = document.body.getBoundingClientRect();
              return [document.documentElement.clientWidth, html.x, html.width, body.x, body.width];
            })())
            "#,
        )
        .expect("default-visible both-edge viewport gutter should evaluate"),
        "[800,0,800,0,800]"
    );

    vm.eval(
        r#"
        document.documentElement.style.cssText = "margin:0;overflow:visible";
        document.body.style.cssText = "display:contents;overflow:scroll";
        document.body.innerHTML = "";
        "#,
    )
    .expect("display-contents body fixture should initialize");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("String(document.documentElement.getBoundingClientRect().width)")
            .expect("display-contents viewport width should evaluate"),
        "800",
        "overflow-body-propagation-003: a body without a principal box cannot define the viewport"
    );

    vm.eval("document.body.style.display = 'block'")
        .expect("principal body fixture should initialize");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("String(document.documentElement.getBoundingClientRect().width)")
            .expect("principal-body viewport width should evaluate"),
        "800",
    );
    let hit = crate::native_bridge::element::observable_scrollbar_hit_test(
        &vm._context_host.borrow(),
        vm.document_runtime.document_handle(),
        moli_layout::LayoutPoint::new(796.0, 20.0),
    )
    .unwrap();
    assert!(
        hit.is_some(),
        "a principal body with overflow:scroll defines the viewport controls"
    );
}
#[test]
fn overlay_scrollbars_preserve_box_intrinsic_ratio_and_vertical_writing_layout() {
    let mut vm = new_storage_test_vm("https://overlay-scrollbar-box-model.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <style>
              .case {
                margin: 0;
                overflow: scroll;
                scrollbar-gutter: stable both-edges;
              }
              .case > div { width: 100%; height: 100%; }
              #border {
                box-sizing: border-box;
                width: 200px; height: 100px;
                padding: 10px; border: 5px solid;
              }
              #content {
                box-sizing: content-box;
                width: 200px; height: 100px;
                padding: 10px; border: 5px solid;
              }
              .auto {
                box-sizing: border-box;
                width: 200px; height: auto;
                min-height: 80px; max-height: 120px;
              }
              #auto-small > div { width: 400px; height: 20px; }
              #auto-mid > div { width: 400px; height: 90px; }
              #auto-large > div { width: 400px; height: 150px; }
              #ratio {
                box-sizing: border-box;
                width: 200px; height: auto;
                aspect-ratio: 2;
              }
              #vertical {
                box-sizing: border-box;
                width: 200px; height: 100px;
                writing-mode: vertical-rl;
              }
            </style>
            <div id="border" class="case"><div></div></div>
            <div id="content" class="case"><div></div></div>
            <div id="auto-small" class="case auto"><div></div></div>
            <div id="auto-mid" class="case auto"><div></div></div>
            <div id="auto-large" class="case auto"><div></div></div>
            <div id="ratio" class="case"><div></div></div>
            <div id="vertical" class="case"><div></div></div>`;
        })()
        "#,
    )
    .expect("overlay scrollbar box fixture should initialize");
    publish_layout_for_test(&mut vm);

    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify([
              "border", "content", "auto-small", "auto-mid", "auto-large", "ratio", "vertical"
            ].map(id => {
              const scroller = document.getElementById(id);
              const child = scroller.firstElementChild;
              const outer = scroller.getBoundingClientRect();
              const inner = child.getBoundingClientRect();
              return [
                scroller.offsetWidth, scroller.offsetHeight,
                scroller.clientWidth, scroller.clientHeight,
                scroller.clientLeft, scroller.clientTop,
                inner.x - outer.x, inner.y - outer.y, inner.width, inner.height,
              ];
            }))
            "#,
        )
        .expect("overlay scrollbar box metrics should evaluate"),
        "[[200,100,190,90,5,5,15,15,170,70],[230,130,220,120,5,5,15,15,200,100],[200,80,200,80,0,0,0,0,400,20],[200,90,200,90,0,0,0,0,400,90],[200,120,200,120,0,0,0,0,400,150],[200,100,200,100,0,0,0,0,200,100],[200,100,200,100,0,0,0,0,200,100]]"
    );
}
#[cfg(feature = "devtools")]
#[test]
fn nested_and_sibling_scrollbar_drags_stay_bound_to_the_pressed_scroller() {
    let mut vm = new_storage_test_vm("https://nested-overlay-scrollbar-input.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <div id="outer" style="position:absolute;left:20px;top:20px;width:280px;height:200px;overflow:auto">
              <div style="position:relative;width:620px;height:500px">
                <div id="inner" style="position:absolute;left:30px;top:30px;width:180px;height:120px;overflow:auto">
                  <div style="width:420px;height:320px"></div>
                </div>
              </div>
            </div>
            <div id="sibling" style="position:absolute;left:340px;top:20px;width:180px;height:120px;overflow:auto">
              <div style="width:420px;height:320px"></div>
            </div>
            <div id="horizontal" style="position:absolute;left:340px;top:180px;width:220px;height:100px;overflow:auto">
              <div style="width:600px;height:60px"></div>
            </div>
            <div id="thin-child" style="position:absolute;left:600px;top:20px;width:160px;height:120px;overflow:auto;scrollbar-width:thin">
              <div style="width:400px;height:320px"></div>
            </div>
            <div id="rtl-child" style="position:absolute;left:600px;top:180px;width:160px;height:120px;overflow:auto;direction:rtl">
              <div style="width:400px;height:320px"></div>
            </div>`;
          window.__nestedScrollbarDomEvents = [];
          for (const name of ["pointerdown", "pointermove", "pointerup", "mousedown", "mousemove", "mouseup", "click"]) {
            document.addEventListener(name, () => __nestedScrollbarDomEvents.push(name), true);
          }
        })()
        "#,
    )
    .expect("nested scrollbar fixture should initialize");
    publish_layout_for_test(&mut vm);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify([
              outer.clientWidth, outer.clientHeight, outer.scrollWidth, outer.scrollHeight,
              inner.clientWidth, inner.clientHeight, inner.scrollWidth, inner.scrollHeight,
              sibling.clientWidth, sibling.clientHeight,
              horizontal.clientWidth, horizontal.clientHeight,
              horizontal.scrollWidth, horizontal.scrollHeight,
              document.getElementById("thin-child").clientWidth,
              document.getElementById("thin-child").clientHeight,
              document.getElementById("rtl-child").clientWidth,
              document.getElementById("rtl-child").clientHeight,
              document.getElementById("rtl-child").clientLeft,
              document.getElementById("rtl-child").scrollLeft
            ])"#,
        )
        .expect("multi-scroller metrics should evaluate"),
        "[280,200,620,500,180,120,420,320,180,120,220,100,600,100,160,120,160,120,0,0]"
    );

    // Start on the nested vertical thumb, then move and release over the
    // sibling's scrollbar. Native dragging captures the originally pressed
    // scrollbar instead of retargeting every move by viewport hit testing.
    vm.dispatch_mouse_event_at_point(225.0, 75.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("nested thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(515.0, 115.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("captured nested thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(515.0, 115.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("captured nested thumb release should dispatch");
    publish_layout_for_test(&mut vm);
    let after_nested: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify([inner.scrollTop, outer.scrollTop, sibling.scrollTop])")
            .expect("nested drag state should evaluate"),
    )
    .expect("nested drag state should be JSON");
    assert!(
        after_nested[0].as_f64().is_some_and(|value| value > 100.0),
        "nested thumb should move its own element: {after_nested}"
    );
    assert_eq!(after_nested[1], 0);
    assert_eq!(after_nested[2], 0);

    vm.dispatch_mouse_event_at_point(515.0, 45.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("sibling thumb press should dispatch after captured release");
    vm.dispatch_mouse_event_at_point(515.0, 85.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("sibling thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(515.0, 85.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("sibling thumb release should dispatch");

    vm.dispatch_mouse_event_at_point(370.0, 275.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("horizontal child thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(450.0, 275.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("horizontal child thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(450.0, 275.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("horizontal child thumb release should dispatch");

    vm.dispatch_mouse_event_at_point(758.0, 45.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("thin vertical thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(758.0, 75.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("thin vertical thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(758.0, 75.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("thin vertical thumb release should dispatch");
    vm.dispatch_mouse_event_at_point(630.0, 138.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("thin horizontal thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(690.0, 138.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("thin horizontal thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(690.0, 138.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("thin horizontal thumb release should dispatch");

    vm.dispatch_mouse_event_at_point(607.0, 205.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("RTL left-edge vertical thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(607.0, 235.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("RTL left-edge vertical thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(607.0, 235.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("RTL left-edge vertical thumb release should dispatch");
    vm.dispatch_mouse_event_at_point(720.0, 292.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("RTL horizontal thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(660.0, 292.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("RTL horizontal thumb move should dispatch toward the negative range");
    vm.dispatch_mouse_event_at_point(660.0, 292.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("RTL horizontal thumb release should dispatch");

    // Move the nested scroller partly above its parent's clip, then prove the
    // remaining visible piece of its thumb is hittable in the new space.
    vm.eval("outer.scrollTop = 50; inner.scrollTop = 0")
        .expect("ancestor and nested scroll positions should reset");
    publish_layout_for_test(&mut vm);
    vm.dispatch_mouse_event_at_point(225.0, 25.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("partly clipped nested thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 45.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("partly clipped captured move should dispatch outside the scroller");
    vm.dispatch_mouse_event_at_point(700.0, 45.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("partly clipped captured release should dispatch");

    vm.dispatch_mouse_event_at_point(295.0, 65.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("outer thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(295.0, 125.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("outer thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(295.0, 125.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("outer thumb release should dispatch");

    publish_layout_for_test(&mut vm);
    let result: serde_json::Value = serde_json::from_str(
        &vm.eval(
            "JSON.stringify([outer.scrollTop, inner.scrollTop, sibling.scrollTop, horizontal.scrollLeft, document.getElementById('thin-child').scrollLeft, document.getElementById('thin-child').scrollTop, document.getElementById('rtl-child').scrollLeft, document.getElementById('rtl-child').scrollTop, __nestedScrollbarDomEvents])",
        )
        .expect("multi-scroller drag state should evaluate"),
    )
    .expect("multi-scroller drag state should be JSON");
    assert!(result[0].as_f64().is_some_and(|value| value > 200.0));
    assert!(result[1].as_f64().is_some_and(|value| value > 50.0));
    assert!(result[2].as_f64().is_some_and(|value| value > 100.0));
    assert!(result[3].as_f64().is_some_and(|value| value > 200.0));
    assert!(result[4].as_f64().is_some_and(|value| value > 150.0));
    assert!(result[5].as_f64().is_some_and(|value| value > 80.0));
    assert!(result[6].as_f64().is_some_and(|value| value < -150.0));
    assert!(result[7].as_f64().is_some_and(|value| value > 80.0));
    assert_eq!(result[8], serde_json::json!([]));
}
#[cfg(feature = "devtools")]
#[test]
fn transformed_scrollbar_drag_uses_local_motion_clamps_and_cancels_on_button_loss() {
    let mut vm = new_storage_test_vm("https://transformed-overlay-scrollbar-input.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <div id="scaled" style="position:absolute;left:50px;top:350px;width:160px;height:100px;overflow:auto;transform:scale(2);transform-origin:0 0">
              <div style="width:400px;height:300px"></div>
            </div>
            <div id="releaseTarget" style="position:absolute;left:650px;top:350px;width:140px;height:220px"></div>`;
          window.__transformedScrollbarDomEvents = [];
          for (const name of ["pointermove", "mousemove"]) {
            document.addEventListener(name, () => __transformedScrollbarDomEvents.push(name), true);
          }
        })()
        "#,
    )
    .expect("transformed scrollbar fixture should initialize");
    publish_layout_for_test(&mut vm);

    let hit = crate::native_bridge::element::observable_scrollbar_hit_test(
        &vm._context_host.borrow(),
        vm.document_runtime.document_handle(),
        moli_layout::LayoutPoint::new(355.0, 400.0),
    )
    .expect("transformed scrollbar hit test should succeed")
    .expect("scaled vertical thumb should be hit");
    assert_eq!(hit.part, moli_layout::LayoutScrollbarPart::Thumb);
    assert_eq!(
        hit.scrollbar.axis,
        moli_layout::LayoutScrollbarAxis::Vertical
    );

    // Cross-axis motion does nothing. Each later move is absolute from the
    // original press, and forty viewport pixels are twenty local pixels under
    // scale(2), rather than forty CSS pixels or a sum of prior move deltas.
    vm.dispatch_mouse_event_at_point(355.0, 400.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("scaled thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 400.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("scaled cross-axis-only captured move should dispatch");
    assert_eq!(
        vm.eval("scaled.scrollTop")
            .expect("cross-axis-only scaled scrollTop should evaluate"),
        "0"
    );
    vm.dispatch_mouse_event_at_point(700.0, 420.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("first scaled incremental thumb move should dispatch");
    publish_layout_for_test(&mut vm);
    let first_move = vm
        .eval("scaled.scrollTop")
        .expect("first scaled scrollTop should evaluate")
        .parse::<f64>()
        .expect("first scaled scrollTop should be numeric");
    assert!(
        (first_move - 10.0 * f64::from(hit.scrollbar.drag_ratio())).abs() < 0.01,
        "scrollTop={first_move}"
    );
    vm.dispatch_mouse_event_at_point(700.0, 440.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("scaled captured thumb move should dispatch outside its element");
    vm.dispatch_mouse_event_at_point(700.0, 440.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("scaled captured thumb release should dispatch");
    publish_layout_for_test(&mut vm);
    let moderate = vm
        .eval("scaled.scrollTop")
        .expect("scaled scrollTop should evaluate")
        .parse::<f64>()
        .expect("scaled scrollTop should be numeric");
    assert!(
        (moderate - 20.0 * f64::from(hit.scrollbar.drag_ratio())).abs() < 0.01,
        "scrollTop={moderate}"
    );

    vm.eval("scaled.scrollTop = 0")
        .expect("scaled scrollTop should reset");
    publish_layout_for_test(&mut vm);
    vm.dispatch_mouse_event_at_point(355.0, 400.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("scaled lower-clamp thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 590.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("scaled lower-clamp thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 590.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("scaled lower-clamp thumb release should dispatch");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("scaled.scrollTop")
            .expect("maximum scaled scrollTop should evaluate"),
        "200"
    );

    vm.dispatch_mouse_event_at_point(355.0, 490.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("scaled upper-clamp thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 300.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("scaled upper-clamp thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 300.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("scaled upper-clamp thumb release should dispatch");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("scaled.scrollTop")
            .expect("minimum scaled scrollTop should evaluate"),
        "0"
    );

    // Losing the primary-button bit cancels native capture. Later moves must
    // return to DOM dispatch and must not continue scrolling the old element.
    vm.dispatch_mouse_event_at_point(355.0, 400.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("cancelable scaled thumb press should dispatch");
    vm.dispatch_mouse_event_at_point(700.0, 440.0, "mousemove", -1, Some(0), 0.0, 0.0)
        .expect("primary-button loss should cancel native drag");
    vm.dispatch_mouse_event_at_point(700.0, 500.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("post-cancel DOM move should dispatch");
    let cancelled: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify([scaled.scrollTop, __transformedScrollbarDomEvents])")
            .expect("cancelled transformed drag state should evaluate"),
    )
    .expect("cancelled transformed drag state should be JSON");
    assert_eq!(cancelled[0], 0);
    assert!(
        cancelled[1]
            .as_array()
            .is_some_and(|events| events.iter().any(|event| event == "mousemove")),
        "post-cancel moves should return to the DOM: {cancelled}"
    );
}
#[cfg(feature = "devtools")]
#[test]
fn document_replacement_cancels_old_scrollbar_capture_and_allows_a_new_drag() {
    let mut vm = new_storage_test_vm("https://replacement-overlay-scrollbar-input.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <div id="retiringScroller" style="width:200px;height:100px;overflow:auto">
              <div style="width:400px;height:300px"></div>
            </div>`;
          window.__retiredScroller = retiringScroller;
        })()
        "#,
    )
    .expect("retiring scrollbar fixture should initialize");
    publish_layout_for_test(&mut vm);
    vm.dispatch_mouse_event_at_point(196.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("retiring thumb press should dispatch");

    vm.eval(
        r#"
        document.open();
        document.write(`<!doctype html><style>html,body{margin:0}</style>
          <div id="replacementScroller" style="width:200px;height:100px;overflow:auto">
            <div style="width:400px;height:300px"></div>
          </div>
          <div id="replacementTarget" style="position:absolute;left:300px;top:0;width:100px;height:100px"></div>`);
        document.close();
        window.__replacementMoves = [];
        replacementTarget.addEventListener("pointermove", () => __replacementMoves.push("pointermove"));
        replacementTarget.addEventListener("mousemove", () => __replacementMoves.push("mousemove"));
        "#,
    )
    .expect("document.open should install the replacement input fixture");
    publish_layout_for_test(&mut vm);

    vm.dispatch_mouse_event_at_point(320.0, 20.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("replacement-document move should dispatch normally");
    let replacement_move: serde_json::Value = serde_json::from_str(
        &vm.eval("JSON.stringify([__retiredScroller.scrollTop, __replacementMoves])")
            .expect("replacement move state should evaluate"),
    )
    .expect("replacement move state should be JSON");
    assert_eq!(replacement_move[0], 0);
    assert_eq!(
        replacement_move[1],
        serde_json::json!(["pointermove", "mousemove"])
    );

    vm.dispatch_mouse_event_at_point(196.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("replacement thumb press should start a fresh drag");
    vm.dispatch_mouse_event_at_point(196.0, 40.0, "mousemove", -1, Some(1), 0.0, 0.0)
        .expect("replacement thumb move should dispatch");
    vm.dispatch_mouse_event_at_point(196.0, 40.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("replacement thumb release should dispatch");
    publish_layout_for_test(&mut vm);
    let replacement_scroll = vm
        .eval("replacementScroller.scrollTop")
        .expect("replacement scroller state should evaluate")
        .parse::<f64>()
        .expect("replacement scrollTop should be numeric");
    assert!(replacement_scroll > 60.0, "scrollTop={replacement_scroll}");
}
#[test]
fn closed_absolute_popover_does_not_expand_root_scrollable_overflow() {
    let mut vm = new_storage_test_vm("https://closed-popover-overflow.test/");
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        outer_width: 800,
        outer_height: 600,
        device_pixel_ratio: 1.0,
        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,

        ..Default::default()
    }))
    .expect("popover overflow viewport surface should update");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = `
            <nav style="overflow:hidden;width:100%;height:40px">
              <tool-tip id="tip" popover="manual"
                style="position:absolute;left:900px;width:200px;height:20px">
                Tooltip
              </tool-tip>
            </nav>
            <main style="height:1200px"></main>`;
        })()
        "#,
    )
    .expect("closed popover overflow fixture should initialize");

    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify([tip.getBoundingClientRect().width, document.documentElement.scrollWidth])")
            .expect("closed popover geometry should evaluate"),
        "[0,800]"
    );

    vm.eval("tip.showPopover()").expect("popover should open");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify([tip.getBoundingClientRect().width, document.documentElement.scrollWidth])")
            .expect("open popover geometry should evaluate"),
        "[200,1100]"
    );

    vm.eval("tip.hidePopover()").expect("popover should close");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify([tip.getBoundingClientRect().width, document.documentElement.scrollWidth])")
            .expect("reclosed popover geometry should evaluate"),
        "[0,800]"
    );
}
#[test]
fn viewport_overlay_preserves_initial_containing_block_for_fixed_and_percentage_layout() {
    let mut vm = new_storage_test_vm("https://root-scrollbar-containing-block.test/");
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        outer_width: 800,
        outer_height: 600,
        device_pixel_ratio: 1.0,
        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,

        ..Default::default()
    }))
    .expect("root gutter viewport surface should update");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.cssText = "margin:0;height:100%";
          document.body.style.cssText = "margin:0;height:100%";
          document.body.innerHTML = `
            <div id="wide" style="width:1600px;height:50%"></div>
            <div id="fixed" style="position:fixed;right:0;bottom:0;width:10px;height:10px"></div>`;
        })()
        "#,
    )
    .expect("percentage root overflow fixture should initialize");
    publish_layout_for_test(&mut vm);

    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify((() => {
              const html = document.documentElement.getBoundingClientRect();
              const body = document.body.getBoundingClientRect();
              const wideRect = wide.getBoundingClientRect();
              const fixedRect = fixed.getBoundingClientRect();
              return [
                document.documentElement.clientWidth,
                document.documentElement.clientHeight,
                document.documentElement.scrollWidth,
                document.documentElement.scrollHeight,
                html.x, html.width, html.height,
                body.x, body.width, body.height,
                wideRect.width, wideRect.height,
                fixedRect.x, fixedRect.y
              ];
            })())
            "#,
        )
        .expect("percentage root overflow metrics should evaluate"),
        "[800,600,1600,600,0,800,600,0,800,600,1600,300,790,590]"
    );

    vm.eval(
        r#"
        document.documentElement.style.cssText =
          "margin:0;height:100%;overflow:auto;scrollbar-gutter:stable both-edges";
        document.body.style.cssText = "margin:0;height:100%";
        document.body.innerHTML = '<div id="content"></div>';
        "#,
    )
    .expect("stable root gutter fixture should initialize");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify((() => {
              const html = document.documentElement.getBoundingClientRect();
              const body = document.body.getBoundingClientRect();
              return [
                document.documentElement.clientWidth,
                document.documentElement.clientHeight,
                document.documentElement.scrollWidth,
                document.documentElement.scrollHeight,
                html.x, html.width, body.x, body.width
              ];
            })())
            "#,
        )
        .expect("empty stable root gutter metrics should evaluate"),
        "[800,600,800,600,0,800,0,800]"
    );

    vm.eval("content.style.height = '1200px'")
        .expect("stable root fixture should overflow vertically");
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify((() => {
              const html = document.documentElement.getBoundingClientRect();
              const body = document.body.getBoundingClientRect();
              return [
                document.documentElement.clientWidth,
                document.documentElement.clientHeight,
                document.documentElement.scrollWidth,
                document.documentElement.scrollHeight,
                html.x, html.width, body.x, body.width
              ];
            })())
            "#,
        )
        .expect("overflowing stable root gutter metrics should evaluate"),
        "[800,600,800,1200,0,800,0,800]"
    );

    vm.eval(
        r#"
        document.documentElement.style.cssText =
          "margin:0;height:100%;overflow:auto;direction:rtl";
        document.body.style.cssText = "margin:0;height:100%";
        content.style.height = "1200px";
        "#,
    )
    .expect("RTL root scrollbar fixture should initialize");
    publish_layout_for_test(&mut vm);
    let right = crate::native_bridge::element::observable_scrollbar_hit_test(
        &vm._context_host.borrow(),
        vm.document_runtime.document_handle(),
        moli_layout::LayoutPoint::new(796.0, 30.0),
    )
    .expect("RTL root right-edge hit test should succeed");
    assert!(
        right.is_some_and(|hit| {
            hit.scrollbar.axis == moli_layout::LayoutScrollbarAxis::Vertical
        })
    );
    let left = crate::native_bridge::element::observable_scrollbar_hit_test(
        &vm._context_host.borrow(),
        vm.document_runtime.document_handle(),
        moli_layout::LayoutPoint::new(5.0, 30.0),
    )
    .expect("RTL root left-edge hit test should succeed");
    assert_eq!(
        left, None,
        "the root viewport scrollbar stays physical-right"
    );
}
#[test]
fn element_scroll_methods_leave_a_detached_element_at_zero() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const div = document.createElement("div");
              div.scroll(50, 60);
              const first = [div.scrollLeft, div.scrollTop];
              div.scrollTo({ left: 10 });
              const second = [div.scrollLeft, div.scrollTop];
              div.scrollBy({ left: 5, top: 7 });
              const third = [div.scrollLeft, div.scrollTop];
              div.scroll({});
              const fourth = [div.scrollLeft, div.scrollTop];
              div.scroll();
              const fifth = [div.scrollLeft, div.scrollTop];
              return JSON.stringify({
                protoScroll: typeof Element.prototype.scroll,
                protoScrollTo: typeof Element.prototype.scrollTo,
                protoScrollBy: typeof Element.prototype.scrollBy,
                first,
                second,
                third,
                fourth,
                fifth,
                enumerable: Object.prototype.propertyIsEnumerable.call(Element.prototype, "scroll")
              });
            })()
            "#,
        )
        .expect("element scroll method probe should evaluate");

    assert_eq!(
        result,
        r#"{"protoScroll":"function","protoScrollTo":"function","protoScrollBy":"function","first":[0,0],"second":[0,0],"third":[0,0],"fourth":[0,0],"fifth":[0,0],"enumerable":true}"#
    );
}

#[test]
fn borrowed_geometry_calls_create_rectangles_in_the_receiver_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-geometry-calls-create-rectangles-in-the-receiver-realm.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
          for (const [owner, caller] of [[window, child], [child, window]]) {
            const box = owner.document.body.appendChild(owner.document.createElement('div'));
            box.textContent = 'line';
            const range = owner.document.createRange();
            range.selectNodeContents(box);
            for (const [proto, target] of [[caller.Element.prototype, box], [caller.Range.prototype, range]]) {
              const rect = proto.getBoundingClientRect.call(target);
              const list = proto.getClientRects.call(target);
              if (!(rect instanceof owner.DOMRect) || !(list instanceof owner.DOMRectList)) return false;
              for (let i = 0; i < list.length; i++) {
                if (!(list.item(i) instanceof owner.DOMRect)) return false;
              }
            }
            const empty = caller.Range.prototype.getClientRects.call(owner.document.createRange());
            if (empty.length !== 0 || !(empty instanceof owner.DOMRectList)) return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn scroll_setters_propagate_abrupt_numeric_conversion() {
    let mut vm = new_storage_html_test_vm("https://scroll-setter-conversion.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const element = document.createElement('div');
            const marker = {};
            for (const name of ['scrollTop', 'scrollLeft']) {
              for (const attached of [false, true]) {
                if (attached) document.body.append(element);
                let count = 0;
                try {
                  element[name] = {valueOf() { count++; throw marker; }};
                  return name + ' swallowed';
                } catch (e) { if (e !== marker || count !== 1) return 'conversion'; }
                try { element[name] = Symbol(); return 'symbol'; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
                element[name] = Infinity;
                if (element[name] !== 0) return name;
                element.remove();
              }
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

fn text_area_vm(markup: &str) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://text-area.test/",
        &format!("<!doctype html><style>textarea{{font:16px/20px sans-serif}}</style>{markup}"),
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm
}

// One line would reach down to 72px if it started in the middle.
#[test]
fn the_contents_of_a_text_area_start_at_its_top() {
    let mut vm = text_area_vm(
        "<textarea id=field style='box-sizing:border-box;height:60px;border:0;\
         padding:0 0 32px'>x</textarea>",
    );

    for (value, scroll_height) in [("x", "60"), ("x\\nx", "72"), ("x", "60")] {
        vm.eval(&format!("field.value='{value}'")).unwrap();
        assert_eq!(
            vm.eval("String(field.scrollHeight)").unwrap(),
            scroll_height,
            "{value}"
        );
    }
}

#[test]
fn split_inline_cssom_offsets_and_bounding_rects_match_chromium() {
    use moli_page_types::LayoutPolicy;

    let markup = r##"<!doctype html><html><head><style>
        html, body { margin: 0; padding: 0; font: 16px/20px sans-serif }
    </style></head><body>
        <a id="a1" href="#a1"><div style="width:120px;height:20px">Block child</div></a>
        <a id="a2" href="#a2"><div style="display:flex;width:120px;height:20px"><span>x</span><span>y</span></div></a>
        <a id="a3" href="#a3">before<div style="width:100px;height:20px">block</div>after</a>
        <a id="a4" href="#a4">
          <div style="display:grid;width:120px;height:20px"><span>g</span></div>
        </a>
        <a id="empty" href="#empty"></a>
        <div id="scroller" style="width:300px;height:40px;overflow:auto;padding-left:20px">
          <div style="height:30px"></div>
          <a id="in_scroller" href="#s"><div style="width:120px;height:20px">inside</div></a>
          <div style="height:100px"></div>
        </div>
    </body></html>"##;

    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = new_parsed_test_vm("https://split-inline-2760.test/", markup);
        vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
            inner_width: 800,
            inner_height: 600,
            device_pixel_ratio: 1.0,
            ..Default::default()
        }))
        .unwrap();
        vm.set_layout_policy(policy);
        let result: serde_json::Value = serde_json::from_str(
            &vm.eval(
                r#"JSON.stringify((() => {
                    const measure = id => {
                        const el = document.getElementById(id);
                        const r = el.getBoundingClientRect();
                        return {
                            ow: el.offsetWidth,
                            oh: el.offsetHeight,
                            ol: el.offsetLeft,
                            ot: el.offsetTop,
                            x: Math.round(r.x),
                            y: Math.round(r.y),
                            w: Math.round(r.width),
                            h: Math.round(r.height),
                            rectCount: el.getClientRects().length,
                        };
                    };
                    return {
                        a1: measure('a1'),
                        a2: measure('a2'),
                        a3: measure('a3'),
                        a4: measure('a4'),
                        empty: measure('empty'),
                        inScroller: measure('in_scroller'),
                    };
                })())"#,
            )
            .unwrap(),
        )
        .unwrap();

        assert_eq!(result["a1"]["ow"], 800, "{policy:?}: {result}");
        assert_eq!(result["a1"]["oh"], 20, "{policy:?}: {result}");
        assert_eq!(result["a1"]["w"], 800, "{policy:?}: {result}");
        assert_eq!(result["a1"]["h"], 20, "{policy:?}: {result}");

        // #a2 has a zero-width trailing continuation sharing #a3's line;
        // getBoundingClientRect must skip empty (width == 0) rects when a
        // non-empty rect exists, keeping height = 20 while offsetWidth = 800.
        assert_eq!(result["a2"]["ow"], 800, "{policy:?}: {result}");
        assert!(
            result["a2"]["oh"].as_i64().unwrap() >= 20,
            "{policy:?}: {result}"
        );
        assert_eq!(result["a2"]["w"], 800, "{policy:?}: {result}");
        assert_eq!(result["a2"]["h"], 20, "{policy:?}: {result}");

        // #a3 preserves mixed inline + block + inline geometry across all 3 boxes.
        assert_eq!(result["a3"]["ow"], 800, "{policy:?}: {result}");
        assert_eq!(result["a3"]["w"], 800, "{policy:?}: {result}");
        assert!(
            result["a3"]["oh"].as_i64().unwrap() > 40,
            "{policy:?}: {result}"
        );
        assert!(
            result["a3"]["h"].as_i64().unwrap() > 40,
            "{policy:?}: {result}"
        );
        assert_eq!(result["a3"]["rectCount"], 3, "{policy:?}: {result}");

        // #a4 (whitespace around grid block child) reports containing-block-wide wrapper.
        assert_eq!(result["a4"]["ow"], 800, "{policy:?}: {result}");
        assert_eq!(result["a4"]["w"], 800, "{policy:?}: {result}");
        assert_eq!(result["a4"]["h"], 20, "{policy:?}: {result}");

        // Negative control: empty non-split inline stays zero-width with 1 client rect.
        assert_eq!(result["empty"]["ow"], 0, "{policy:?}: {result}");
        assert_eq!(result["empty"]["w"], 0, "{policy:?}: {result}");
        assert_eq!(result["empty"]["rectCount"], 1, "{policy:?}: {result}");

        // Scrolled container: anonymous block wrapper uses container content width (300px)
        // at content-box x=20 and moves by the scroll offset when scrolled.
        assert_eq!(result["inScroller"]["ow"], 300, "{policy:?}: {result}");
        assert_eq!(result["inScroller"]["w"], 300, "{policy:?}: {result}");
        assert_eq!(result["inScroller"]["x"], 20, "{policy:?}: {result}");

        if policy == LayoutPolicy::Realtime {
            let before_y = result["inScroller"]["y"].as_i64().unwrap();
            let after_y: i64 = vm
                .eval("scroller.scrollTop = 25; Math.round(in_scroller.getBoundingClientRect().y)")
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(
                after_y,
                before_y - 25,
                "wrapper must track local container scroll"
            );
        }
    }
}

#[test]
fn split_inline_positioned_children_and_bounding_rect_consumers_match_chromium() {
    use moli_page_types::LayoutPolicy;

    let markup = r##"<!doctype html><html><head><style>
        html, body { margin: 0; padding: 0; font: 16px/20px sans-serif }
    </style></head><body>
        <div style="width:300px">
          <a id="rel_pos">before<div style="position:relative;top:50px;left:25px;width:120px;height:20px">relb</div>after</a>
          <a id="rel_neg">before<div style="position:relative;top:-30px;width:120px;height:20px">reln</div>after</a>
          <a id="rel_pct_auto"><div style="position:relative;top:50%;width:120px;height:20px">auto</div></a>
        </div>
        <div style="width:300px;height:100px">
          <a id="rel_pct_def"><div style="position:relative;top:50%;width:120px;height:20px">def</div></a>
        </div>
        <div id="sc_sticky" style="width:300px;height:60px;overflow:auto">
          <div style="height:30px"></div>
          <a id="sc_sticky_a"><div style="position:sticky;top:5px;width:120px;height:20px">st</div></a>
          <div style="height:200px"></div>
        </div>
        <div id="siv_scroller" style="width:300px;height:40px;overflow:auto">
          <div style="height:100px"></div>
          <a id="siv_a2" href="#a2"><div style="display:flex;width:120px;height:20px"><span>x</span><span>y</span></div></a>
          <a id="siv_a3" href="#a3">before<div style="width:100px;height:20px">b</div>after</a>
          <div style="height:200px"></div>
        </div>
        <a id="io_a2" href="#io2"><div style="display:flex;width:120px;height:20px"><span>x</span><span>y</span></div></a>
        <a id="io_a3" href="#io3">before<div style="width:100px;height:20px">b</div>after</a>
    </body></html>"##;

    let mut vm = new_parsed_test_vm("https://split-inline-consumers-2760.test/", markup);
    vm.set_viewport_surface(Some(crate::protocol_types::ViewportSurface {
        inner_width: 800,
        inner_height: 600,
        device_pixel_ratio: 1.0,
        ..Default::default()
    }))
    .unwrap();
    vm.set_layout_policy(LayoutPolicy::Lazy);
    publish_layout_for_test(&mut vm);
    vm.eval(
        r#"(() => {
            window.__ioRect = null;
            window.__ioObserver = new IntersectionObserver(entries => {
                const b = entries[0].boundingClientRect;
                window.__ioRect = [Math.round(b.x), Math.round(b.y), Math.round(b.width), Math.round(b.height)];
            });
            window.__ioObserver.observe(document.getElementById('io_a2'));
        })()"#,
    )
    .unwrap();
    let io_rect: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(window.__ioRect)").unwrap()).unwrap();

    vm.set_layout_policy(LayoutPolicy::Realtime);
    publish_layout_for_test(&mut vm);

    let result: serde_json::Value = serde_json::from_str(
        &vm.eval(
            r#"JSON.stringify((() => {
                const rectsOf = id => [...document.getElementById(id).getClientRects()]
                    .filter(r => r.width > 0 && r.height > 0)
                    .map(r => [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)]);
                const bboxOf = id => {
                    const b = document.getElementById(id).getBoundingClientRect();
                    return [Math.round(b.x), Math.round(b.y), Math.round(b.width), Math.round(b.height)];
                };

                // Sticky split inline after scrolling scrollTop = 50
                const sc = document.getElementById('sc_sticky');
                const scTop = Math.round(sc.getBoundingClientRect().y);
                sc.scrollTop = 50;
                const stickyBbox = bboxOf('sc_sticky_a');

                // scrollIntoView on #siv_a2 (which has a 0x16 trailing continuation sharing #siv_a3's line)
                const sivSc = document.getElementById('siv_scroller');
                const sivA2 = document.getElementById('siv_a2');
                sivA2.scrollIntoView({ block: 'end' });
                const sivEnd = Math.round(sivSc.scrollTop);
                sivA2.scrollIntoView({ block: 'center' });
                const sivCenter = Math.round(sivSc.scrollTop);

                // Range.getBoundingClientRect on #io_a2
                const range = document.createRange();
                range.selectNode(document.getElementById('io_a2'));
                const rb = range.getBoundingClientRect();
                const rangeBbox = [Math.round(rb.x), Math.round(rb.y), Math.round(rb.width), Math.round(rb.height)];

                return {
                    relPosRects: rectsOf('rel_pos'),
                    relPosBbox: bboxOf('rel_pos'),
                    relPosOh: document.getElementById('rel_pos').offsetHeight,
                    relNegRects: rectsOf('rel_neg'),
                    relNegBbox: bboxOf('rel_neg'),
                    relNegOh: document.getElementById('rel_neg').offsetHeight,
                    relPctAutoBbox: bboxOf('rel_pct_auto'),
                    relPctDefBbox: bboxOf('rel_pct_def'),
                    relPctDefParentY: Math.round(document.getElementById('rel_pct_def').parentElement.getBoundingClientRect().y),
                    scTop,
                    stickyBbox,
                    sivEnd,
                    sivCenter,
                    ioA2Bbox: bboxOf('io_a2'),
                    rangeBbox,
                };
            })())"#,
        )
        .unwrap(),
    )
    .unwrap();

    // Relative positive & negative offsets do not shift/reorder the anonymous block wrapper.
    let pos_rects = result["relPosRects"].as_array().unwrap();
    assert_eq!(pos_rects.len(), 3, "{result}");
    assert!(
        pos_rects[0][1].as_i64().unwrap() < pos_rects[1][1].as_i64().unwrap()
            && pos_rects[1][1].as_i64().unwrap() < pos_rects[2][1].as_i64().unwrap(),
        "positive relative child must keep wrapper in flow order: {result}"
    );
    assert_eq!(
        result["relPosBbox"][3], result["relPosOh"],
        "bbox height and offsetHeight match normal flow span: {result}"
    );
    assert!(
        result["relPosOh"].as_i64().unwrap() < 70,
        "relative top:50px must not inflate split inline height: {result}"
    );

    let neg_rects = result["relNegRects"].as_array().unwrap();
    assert_eq!(neg_rects.len(), 3, "{result}");
    assert!(
        neg_rects[0][1].as_i64().unwrap() < neg_rects[1][1].as_i64().unwrap()
            && neg_rects[1][1].as_i64().unwrap() < neg_rects[2][1].as_i64().unwrap(),
        "negative relative child must keep wrapper in flow order: {result}"
    );
    assert_eq!(
        result["relNegBbox"][3], result["relNegOh"],
        "negative relative offset must not inflate height: {result}"
    );

    // Percentage top:50% resolves to 0 in auto-height CB and is removed in definite-height CB.
    assert_eq!(result["relPctAutoBbox"][2], 300, "{result}");
    assert_eq!(result["relPctAutoBbox"][3], 20, "{result}");
    assert_eq!(
        result["relPctDefBbox"][1], result["relPctDefParentY"],
        "definite-height CB percentage top:50% must not shift wrapper: {result}"
    );

    // Sticky split inline wrapper stays at scrolled flow position (scTop + 30 - 50 = scTop - 20).
    let sc_top = result["scTop"].as_i64().unwrap();
    assert_eq!(result["stickyBbox"][1], sc_top - 20, "{result}");
    assert_eq!(result["stickyBbox"][2], 300, "{result}");
    assert_eq!(result["stickyBbox"][3], 20, "{result}");

    // scrollIntoView ignores trailing 0x16 continuation (100px spacer + 20px box in 40px scroller):
    // end -> 120 - 40 = 80, center -> 100 - 10 = 90.
    assert_eq!(result["sivEnd"], 80, "{result}");
    assert_eq!(result["sivCenter"], 90, "{result}");

    // Range.getBoundingClientRect ignores trailing 0x16 continuation.
    assert_eq!(result["rangeBbox"], result["ioA2Bbox"], "{result}");
    assert_eq!(result["ioA2Bbox"][3], 20, "{result}");

    // IntersectionObserver entry.boundingClientRect ignores trailing 0x16 continuation.
    assert_eq!(io_rect, result["ioA2Bbox"], "io={io_rect}, result={result}");
}
