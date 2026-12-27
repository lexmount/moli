use super::*;

#[cfg(feature = "devtools")]
const LAYER_PAGE: &str = r#"<html><body style="margin:0">
<div id=plain style="position:absolute;left:100px;top:100px;width:200px;height:100px">
  <div id=child style="position:absolute;left:20px;top:30px;width:60px;height:40px"></div>
</div>
<div id=static style="margin-left:300px;margin-top:10px;width:100px;height:50px"></div>
</body></html>"#;

#[cfg(feature = "devtools")]
#[test]
fn mouse_layer_coordinates_follow_the_nearest_positioned_ancestor_like_blink() {
    let mut vm = new_rendered_test_vm("https://mouse-layer-coordinates.test/", LAYER_PAGE);
    vm.eval(
        r#"
        window.__layers = [];
        for (const type of ["mousedown", "mouseup", "click"]) {
            document.addEventListener(type, event => window.__layers.push([
                event.type, event.target.id, event.layerX, event.layerY,
            ]), true);
        }
        "#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);

    for (x, y) in [(250.6, 120.4), (160.0, 165.0), (330.0, 30.0)] {
        vm.dispatch_mouse_event_at_point(x, y, "mousedown", 0, Some(1), 0.0, 0.0)
            .expect("trusted mouse press");
        vm.dispatch_mouse_event_at_point(x, y, "mouseup", 0, Some(0), 0.0, 0.0)
            .expect("trusted mouse release");
    }
    assert_eq!(
        vm.eval("JSON.stringify(window.__layers.map(entry => entry.join(':')))")
            .unwrap(),
        r#"["mousedown:plain:150:20","mouseup:plain:150:20","click:plain:150:20","mousedown:child:40:35","mouseup:child:40:35","click:child:40:35","mousedown:static:330:30","mouseup:static:330:30","click:static:330:30"]"#,
        "positioned targets own layers and the separate static target stays root-relative"
    );
}

#[test]
fn mouse_layer_coordinates_webidl_surface() {
    let mut vm = new_storage_test_vm("https://mouse-layer-webidl.test/");
    let surface = vm
        .eval(
            r#"
            (() => {
              const descriptor = Object.getOwnPropertyDescriptor(MouseEvent.prototype, "layerX");
              const illegal = receiver => {
                try {
                  descriptor.get.call(receiver);
                  return "none";
                } catch (error) {
                  return error.name;
                }
              };
              return JSON.stringify([
                [descriptor.enumerable, descriptor.configurable, descriptor.set],
                descriptor.get.name,
                Object.hasOwn(new MouseEvent("mousedown"), "layerX"),
                Object.getOwnPropertyNames(PointerEvent.prototype).includes("layerX"),
                new WheelEvent("wheel").layerX,
                new MouseEvent("mousedown", { clientX: -0.5, clientY: 70.9 }).layerX,
                new MouseEvent("mousedown", { clientX: -0.5, clientY: 70.9 }).layerY,
                new MouseEvent("mousedown", { clientX: 1e30 }).layerX,
                illegal({}),
                illegal(new Event("mousedown")),
              ]);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(
        surface,
        r#"[[true,true,null],"get layerX",false,false,0,-1,70,2147483647,"TypeError","TypeError"]"#,
    );
}

#[test]
fn mouse_offsets_keep_fractional_page_coordinates_on_plain_event_targets() {
    let mut vm = new_storage_test_vm("https://mouse-relative.test/");
    let result = vm
        .eval(
            r#"
            (() => {
                const options = {clientX: 10.25, clientY: 20.75};
                const events = [
                    new MouseEvent("mousemove", options),
                    new PointerEvent("click", options),
                    new DragEvent("dragover", options),
                    new WheelEvent("wheel", options),
                ];
                const position = event => [event.offsetX, event.offsetY, event.layerX, event.layerY];
                const target = new EventTarget();
                return JSON.stringify(events.map(event => {
                    const before = position(event);
                    target.dispatchEvent(event);
                    return [before, position(event)];
                }));
            })()
            "#,
        )
        .unwrap();
    let position = serde_json::json!([10.25, 20.75, 10, 20]);
    let expected = vec![[position.clone(), position]; 4];
    assert_eq!(result, serde_json::to_string(&expected).unwrap());
}

const RELATIVE_POSITION_PAGE: &str = r#"<!doctype html>
<body style="margin:0;height:2000px">
<div id="root" style="margin-left:20px;height:40px"></div>
<div id="positioned" style="position:relative;margin-left:80px;width:200px;height:60px">
  <div id="contents" style="display:contents;position:relative">sample text</div>
</div>
<div id="rotated" style="position:relative;margin-left:100px;width:80px;height:60px;transform-origin:0 0;transform:matrix(0,1,-1,0,0,0)"></div>
<div id="opacity" style="margin-left:100px;width:90px;height:60px;opacity:.5"><div id="opacityChild">opacity</div></div>
<div id="filter" style="margin-left:110px;width:90px;height:60px;filter:blur(1px)"><div id="filterChild">filter</div></div>
<div id="scroll" style="margin-left:120px;width:140px;height:70px;overflow:auto"><div id="scrolled" style="height:300px">scroll child</div></div>
</body>"#;

#[test]
fn element_click_has_no_offset_until_reinitialized_with_a_position() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="target" style="position:absolute;left:40px;top:30px;width:50px;height:20px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const target = document.getElementById("target");
            const offsets = [];
            let click;
            target.onclick = event => {
                click = event;
                offsets.push([event.offsetX, event.offsetY]);
            };
            target.click();
            offsets.push([click.offsetX, click.offsetY]);
            click.initMouseEvent("click", true, true, window, 0, 0, 0, 45, 37,
                                 false, false, false, false, 0, null);
            target.dispatchEvent(click);
            target.dispatchEvent(new PointerEvent("click", {clientX: 0, clientY: 0}));
            return JSON.stringify(offsets);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "[[0,0],[0,0],[5,7],[-40,-30]]");
}

#[test]
fn undispatched_mouse_offsets_preserve_page_coordinates_until_dispatch() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="target" style="position:absolute;left:2px;top:3px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const options = {clientX: 1 / 3, clientY: -2 / 3, view: window};
            const target = document.getElementById("target");
            return JSON.stringify([
                new MouseEvent("mousemove", options),
                new PointerEvent("click", options),
                new DragEvent("dragstart", options),
                new WheelEvent("wheel", options),
            ].map(event => {
                const initial = [event.layerX, event.layerY,
                    event.offsetX === options.clientX, event.offsetY === options.clientY];
                target.dispatchEvent(event);
                return [...initial, event.offsetX, event.offsetY];
            }));
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[[0,-1,true,true,-2,-4],[0,-1,true,true,-2,-4],[0,-1,true,true,-2,-4],[0,-1,true,true,-2,-4]]"
    );
}

#[test]
fn mouse_offsets_preserve_fractional_page_coordinates_without_a_layout_target() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="box" style="position:absolute;left:2px;top:3px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const options = {clientX: 10.25, clientY: -20.75, view: window};
                const events = [
                    new MouseEvent("mousemove", options),
                    new PointerEvent("click", options),
                    new DragEvent("dragover", options),
                    new WheelEvent("wheel", options),
                ];
                const position = event => [event.offsetX, event.offsetY, event.layerX, event.layerY];
                const target = new EventTarget();
                return JSON.stringify(events.map(event => {
                    const before = position(event);
                    target.dispatchEvent(event);
                    const plain = position(event);
                    document.getElementById("box").dispatchEvent(event);
                    const relative = [event.offsetX, event.offsetY];
                    target.dispatchEvent(event);
                    return [before, plain, relative, position(event)];
                }));
            })()
            "#,
        )
        .unwrap();
    let position = serde_json::json!([10.25, -20.75, 10, -21]);
    let expected = vec![
        [
            position.clone(),
            position.clone(),
            serde_json::json!([8, -24]),
            position
        ];
        4
    ];
    assert_eq!(result, serde_json::to_string(&expected).unwrap());
}

#[test]
fn mouse_layer_cache_preserves_fractional_pointer_offsets() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="target" style="position:absolute;left:120px;top:230px;width:100px;height:100px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const offsets = event => [event.offsetX, event.offsetY];
            const undelivered = new PointerEvent("pointermove", {clientX:10.25,clientY:20.75});
            const options = {clientX:150.25,clientY:250.75,view:window};
            const target = document.getElementById("target");
            const moved = new PointerEvent("pointermove", options);
            target.dispatchEvent(moved);
            const cached = [[moved.layerX,moved.layerY], offsets(moved)];
            const clicks = ["click", "auxclick", "contextmenu"].map(type => {
                const event = new PointerEvent(type, options);
                target.dispatchEvent(event);
                return offsets(event);
            });
            return JSON.stringify([offsets(undelivered), cached, clicks]);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[[10.25,20.75],[[30,20],[30.25,20.75]],[[30,21],[30,21],[30,21]]]"
    );
}

#[test]
fn mouse_layer_cache_survives_shadow_dispatch_target_cleanup() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="host"></div>"#,
    );
    let result = eval_with_layout_publications(
        &mut vm,
        r#"
        (function* () {
            const shadow = document.getElementById("host").attachShadow({mode:"open"});
            shadow.innerHTML = '<div id="target" style="position:absolute;left:120px;top:230px;width:100px;height:100px"></div>';
            const target = shadow.getElementById("target");
            yield;
            const event = new MouseEvent("sample", {
                clientX:150, clientY:250, view:window, composed:false,
            });
            const relative = event => [event.layerX,event.layerY,event.offsetX,event.offsetY];
            let during;
            target.addEventListener("sample", event => { during = relative(event); });
            target.dispatchEvent(event);
            const result = [during, event.target === null, relative(event)];
            event.initMouseEvent("sample", false, false, window, 0, 0, 0, 200, 300,
                false, false, false, false, 0, null);
            result.push(relative(event));
            return JSON.stringify(result);
        })()
        "#,
    )
    .unwrap();
    assert_eq!(
        result,
        "[[30,20,30,20],true,[30,20,30,20],[200,300,200,300]]"
    );
}

#[test]
fn mouse_layer_coordinates_include_document_root_and_hidden_backface_layers() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html>
        <html style="margin-left:100px"><body style="margin:0">
        <div id="staticTarget" style="height:25px"></div>
        <div style="margin-left:40px;height:40px;backface-visibility:hidden"><div id="faceChild"></div></div>
        </body></html>"#,
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const layerX = (id, x) => {
                    const event = new MouseEvent("sample", {clientX:x,clientY:10,view:window});
                    document.getElementById(id).dispatchEvent(event);
                    return event.layerX;
                };
                return JSON.stringify([layerX("staticTarget", 150), layerX("faceChild", 165)]);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "[50,25]");
}

#[test]
fn mouse_layer_coordinates_require_a_css_box_for_hidden_backface_layers() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><body style="margin:0">
        <div style="margin-left:100px"><span id="plain" style="backface-visibility:hidden">plain</span></div>
        <div style="margin-left:100px"><span id="atomic" style="display:inline-block;backface-visibility:hidden">atomic</span></div>
        <div style="margin-left:100px"><span id="relative" style="position:relative;backface-visibility:hidden">relative</span></div>
        <div style="margin-left:100px"><span id="grouped" style="opacity:.5;backface-visibility:hidden">grouped</span></div>
        </body>"#,
    );
    let result = vm
        .eval(
            r#"
            JSON.stringify(["plain", "atomic", "relative", "grouped"].map(id => {
                const event = new MouseEvent("sample", {clientX:150, clientY:10, view:window});
                document.getElementById(id).dispatchEvent(event);
                return event.layerX;
            }))
            "#,
        )
        .unwrap();
    assert_eq!(result, "[150,50,50,50]");
}

#[test]
fn mouse_layer_coordinates_use_layout_layers_and_transformed_origins() {
    let mut vm = new_rendered_test_vm("https://mouse-relative.test/", RELATIVE_POSITION_PAGE);
    let result = eval_with_layout_publications(
        &mut vm,
        r#"
(function* () {
    const node = id => document.getElementById(id);
    function relative(target, clientX, clientY) {
        const event = new MouseEvent("sample", {clientX, clientY, view: window});
        target.dispatchEvent(event);
        return [event.offsetX, event.offsetY, event.layerX, event.layerY];
    }
    node("scroll").scrollTop = 40;
    yield;
    const plainScroll = relative(node("scrolled"), 135, 305);
    node("scroll").style.position = "relative";
    yield;
    return JSON.stringify([
        relative(node("positioned"), 110, 75),
        relative(node("contents"), 110, 75),
        relative(node("contents").firstChild, 110, 75),
        relative(node("rotated"), 80, 120),
        relative(node("opacityChild"), 125, 172),
        relative(node("filterChild"), 125, 224),
        plainScroll,
        relative(node("scrolled"), 135, 305),
    ]);
})()
"#,
    )
    .unwrap();
    assert_eq!(
        result,
        "[[30,35,30,35],[110,75,30,35],[30,35,30,35],[20,20,-20,20],[25,12,25,12],[15,4,15,4],[15,65,135,305],[15,65,15,25]]"
    );
}

#[test]
fn mouse_layer_coordinates_use_page_position_sampled_from_the_event_view() {
    let mut vm = new_rendered_test_vm("https://mouse-relative.test/", RELATIVE_POSITION_PAGE);
    let result = eval_with_layout_publications(
        &mut vm,
        r#"
(function* () {
    const root = document.getElementById("root");
    const positioned = document.getElementById("positioned");
    const withView = {clientX: 150, clientY: 100, view: window};
    const withoutView = {clientX: 150, clientY: 100};
    function position(event, target) {
        if (target) target.dispatchEvent(event);
        return [event.clientY, event.pageY, event.offsetX, event.offsetY, event.layerX, event.layerY];
    }
    window.scrollTo(0, 500);
    const sampled = new MouseEvent("sample", withView);
    yield;
    const results = [
        position(new MouseEvent("sample", withView), root),
        position(new MouseEvent("sample", withoutView), root),
        position(new MouseEvent("sample", withView), positioned),
        position(new MouseEvent("sample", withoutView), positioned),
        position(new PointerEvent("sample", withView), root),
        position(new WheelEvent("wheel", withView), null),
    ];
    window.scrollTo(0, 600);
    yield;
    results.push(position(sampled, positioned));
    return JSON.stringify(results);
})()
"#,
    )
    .unwrap();
    assert_eq!(
        result,
        "[[100,600,130,600,150,600],[100,100,130,600,150,100],[100,600,70,560,70,560],[100,100,70,560,70,60],[100,600,130,600,150,600],[100,600,150,600,150,600],[100,600,70,660,70,560]]"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn mouse_layer_coordinates_use_only_accessible_view_offsets() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for sandboxed in [false, true] {
        let mut vm = new_storage_test_vm_with_loader("https://mouse-relative.test/", &loader);
        vm.eval(&format!(
            r#"
            if (!document.documentElement) document.appendChild(document.createElement("html"));
            if (!document.body) document.documentElement.appendChild(document.createElement("body"));
            globalThis.frame = document.createElement("iframe");
            if ({sandboxed}) frame.sandbox = "allow-scripts";
            frame.srcdoc = '<!doctype html><body style="height:1200px">child</body>';
            document.body.appendChild(frame);
            "#
        ))
        .unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "Scrolled MouseEvent view")
            .await;
        publish_layout_for_test(&mut vm);
        let child = vm.live_child_default_runtime_realm_inventory()[0].context_id;
        assert_eq!(
            vm.eval_in_child_default_context(child, "window.scrollTo(0, 200); window.scrollY")
                .unwrap(),
            "200",
        );
        assert_eq!(
            vm.eval(
                r#"(() => {
                    const event = new MouseEvent("sample", {clientY:100, view:frame.contentWindow});
                    return event.pageY + "/" + event.layerY;
                })()"#,
            )
            .unwrap(),
            if sandboxed { "100/100" } else { "300/300" },
        );
    }
}

#[test]
fn mouse_layer_and_offset_coordinates_share_a_cache_per_target() {
    let mut vm = new_rendered_test_vm("https://mouse-relative.test/", RELATIVE_POSITION_PAGE);
    let result = eval_with_layout_publications(
        &mut vm,
        r#"
(function* () {
    const first = document.getElementById("positioned");
    const second = document.getElementById("opacity");
    const event = new MouseEvent("sample", {clientX:110, clientY:75, view:window});
    const results = [];
    first.dispatchEvent(event);
    results.push(event.offsetX);
    first.style.left = "50px";
    first.style.top = "10px";
    yield;
    results.push([event.offsetY, event.layerX, event.layerY]);
    first.dispatchEvent(event);
    results.push(event.layerX);
    second.dispatchEvent(event);
    first.dispatchEvent(event);
    results.push([event.offsetX, event.layerX]);
    second.dispatchEvent(event);
    results.push([event.layerX, event.layerY]);
    event.initMouseEvent("sample", false, false, window, 0, 0, 0, 140, 75,
        false, false, false, false, 0, null);
    first.dispatchEvent(event);
    results.push([event.offsetX, event.layerX]);
    return JSON.stringify(results);
})()
"#,
    )
    .unwrap();
    assert_eq!(result, "[30,[35,30,35],30,[-20,-20],[10,-85],[10,10]]");
}

#[cfg(feature = "devtools")]
#[test]
fn mouse_layer_coordinates_include_page_scroll_for_platform_input() {
    let mut vm = new_rendered_test_vm("https://mouse-relative.test/", RELATIVE_POSITION_PAGE);
    vm.eval(
        r#"
        window.scrollTo(0, 500);
        globalThis.seen = [];
        for (const type of ["pointerdown", "mousedown"]) {
            document.addEventListener(type, event => {
                seen.push([event.type, event.clientY, event.pageY, event.layerY]);
            }, true);
        }
        "#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);
    vm.dispatch_mouse_event_at_point(150.0, 100.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(seen)").unwrap(),
        r#"[["pointerdown",100,600,600],["mousedown",100,600,600]]"#,
    );
}

#[test]
fn predispatch_coordinate_reads_do_not_freeze_mouse_offsets() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-relative.test/",
        r#"<!doctype html><div id="target" style="position:absolute;left:45px;top:24px;width:50px;height:60px"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        const target=document.getElementById("target");
        const event=new MouseEvent("mousemove",{clientX:60,clientY:55});
        const offsets=[event.offsetX,event.offsetY];
        target.addEventListener("mousemove",e=>offsets.push(e.offsetX,e.offsetY));
        target.dispatchEvent(event);
        offsets.join();
    "#,
        )
        .unwrap();
    assert_eq!(result, "60,55,15,31");
}
