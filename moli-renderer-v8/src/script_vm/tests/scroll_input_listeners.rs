use super::*;

const MARKUP: &str = r#"<!doctype html><style>body{margin:0}#leaf{width:100px;height:100px}</style>
<div id=outer><div id=leaf></div></div><div id=sibling></div>"#;

fn wheel(vm: &mut StandaloneScriptVmHarness) {
    vm.dispatch_mouse_event_at_point(40.0, 40.0, "wheel", -1, Some(0), 0.0, 12.0)
        .unwrap();
}

#[test]
fn wheel_cancelability_observes_the_dispatch_path_before_capture() {
    let mut vm = new_parsed_test_vm("https://wheel-listeners.test/", MARKUP);
    vm.eval(
        r#"
        window.trace = [];
        document.getElementById('sibling').addEventListener('wheel', () => {}, {passive:false});
        window.addEventListener('wheel', e => e.preventDefault(), {
            capture:true, once:true, passive:false
        });
        document.getElementById('leaf').addEventListener('wheel', e => {
            e.preventDefault();
            trace.push([e.target.id, e.cancelable, e.defaultPrevented]);
        }, {passive:true});
        document.addEventListener('wheel', e => trace.push(e.cancelable));
        "#,
    )
    .unwrap();
    wheel(&mut vm);
    wheel(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(trace)").unwrap(),
        r#"[["leaf",true,true],true,["leaf",false,false],false]"#
    );
}

#[test]
fn wheel_considers_uncompiled_inline_handlers_before_the_first_listener() {
    let mut vm = new_parsed_test_vm(
        "https://wheel-inline.test/",
        r#"<!doctype html><div onwheel="event.preventDefault();trace.push(event.defaultPrevented)">
           <div id=leaf style="width:100px;height:100px"></div></div>"#,
    );
    vm.eval(
        r#"
        window.trace = [];
        document.getElementById('leaf').addEventListener('wheel', e => trace.push(e.cancelable),
            {passive:true});
        "#,
    )
    .unwrap();
    wheel(&mut vm);
    assert_eq!(vm.eval("JSON.stringify(trace)").unwrap(), "[true,true]");
}

#[test]
fn trusted_wheel_falls_back_to_mousewheel_per_target_and_restores_the_type() {
    let mut vm = new_parsed_test_vm("https://legacy-wheel.test/", MARKUP);
    vm.eval(
        r#"
        window.trace = [];
        const leaf = document.getElementById('leaf');
        const outer = document.getElementById('outer');
        leaf.addEventListener('mousewheel', e => {
            window.saved = e;
            e.preventDefault();
            trace.push([e.type, e instanceof WheelEvent, e.cancelable, e.defaultPrevented]);
        }, {passive:false});
        outer.addEventListener('mousewheel', () => trace.push('duplicate'));
        outer.addEventListener('wheel', e => trace.push([e.type, e === window.saved, e.defaultPrevented]),
            {passive:true});
        "#,
    )
    .unwrap();
    wheel(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify([trace, saved.type])").unwrap(),
        r#"[[["mousewheel",true,true,true],["wheel",true,true]],"wheel"]"#
    );
    assert_eq!(
        vm.eval(
            r#"trace.length = 0;
            leaf.dispatchEvent(new WheelEvent('wheel', {bubbles:true, cancelable:true}));
            JSON.stringify(trace)"#,
        )
        .unwrap(),
        r#"[["wheel",false,false]]"#
    );
}

#[test]
fn wheel_checks_both_listener_names_and_forgets_aborted_registrations() {
    let mut vm = new_parsed_test_vm("https://legacy-wheel-passive.test/", MARKUP);
    vm.eval(
        r#"
        window.trace = [];
        const controller = new AbortController();
        const leaf = document.getElementById('leaf');
        leaf.addEventListener('mousewheel', () => trace.push('duplicate'),
            {passive:false, signal:controller.signal});
        leaf.addEventListener('wheel', e => {
            trace.push(e.cancelable);
            controller.abort();
        }, {passive:true});
        "#,
    )
    .unwrap();
    wheel(&mut vm);
    wheel(&mut vm);
    assert_eq!(vm.eval("JSON.stringify(trace)").unwrap(), "[true,false]");
}

#[test]
fn touch_listener_passivity_is_per_type_and_script_events_keep_their_flags() {
    let mut vm = new_parsed_test_vm("https://touch-listeners.test/", MARKUP);
    vm.eval(
        r#"
        window.trace = [];
        const leaf = document.getElementById('leaf');
        for (const type of ['touchstart','touchmove','wheel']) {
            leaf.addEventListener(type, e => {
                e.preventDefault();
                trace.push([e.type, e.isTrusted, e.cancelable, e.defaultPrevented]);
            }, {passive:true});
        }
        document.addEventListener('touchmove', e => e.preventDefault(),
            {capture:true, passive:false, once:true});
        "#,
    )
    .unwrap();
    for (x, event) in [
        (40.0, "touchstart"),
        (50.0, "touchmove"),
        (60.0, "touchmove"),
    ] {
        vm.dispatch_touch_event_at_point(x, 40.0, event, false)
            .unwrap();
    }
    vm.dispatch_touch_event_at_points(&[], "touchend", false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            leaf.dispatchEvent(new Event('touchstart', {cancelable:true}));
            leaf.dispatchEvent(new WheelEvent('wheel', {cancelable:true}));
            JSON.stringify(trace)
            "#,
        )
        .unwrap(),
        r#"[["touchstart",true,false,false],["touchmove",true,true,true],["touchmove",true,false,false],["touchstart",false,true,false],["wheel",false,true,false]]"#
    );
}
