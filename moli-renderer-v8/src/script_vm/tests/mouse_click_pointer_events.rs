use super::*;
use crate::runtime::RendererPointerEventProperties;

fn click_test_vm() -> StandaloneScriptVmHarness {
    let mut vm = new_rendered_test_vm(
        "https://mouse-click-pointer-events.test/",
        r#"<html><body style="margin:0"><button id=button style="position:absolute;left:0;top:0;width:200px;height:60px">target</button></body></html>"#,
    );
    vm.eval(
        r#"
        window.clicks = [];
        for (const type of ["click", "auxclick", "contextmenu", "dblclick"]) {
            document.addEventListener(type, event => clicks.push(event), true);
        }
        "#,
    )
    .unwrap();
    vm
}

fn click_rows(vm: &mut StandaloneScriptVmHarness) -> serde_json::Value {
    let rows = vm
        .eval(
            r#"
        JSON.stringify(clicks.map(event => [
            event.type, event.constructor.name, event instanceof MouseEvent,
            event.pointerType, event.pointerId, event.button, event.detail, event.isTrusted,
        ]))
        "#,
        )
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            clicks.filter(e => e.type !== "dblclick").every(e =>
                e instanceof PointerEvent && e.isPrimary === false &&
                e.width === 1 && e.height === 1 && e.pressure === 0 &&
                e.tangentialPressure === 0 && e.tiltX === 0 && e.tiltY === 0 &&
                e.twist === 0 && e.altitudeAngle === Math.PI / 2 && e.azimuthAngle === 0 &&
                e.getCoalescedEvents().length === 0)
            "#,
        )
        .unwrap(),
        "true"
    );
    serde_json::from_str(&rows).unwrap()
}

#[test]
fn pointer_active_tracks_the_primary_press_and_label_control_until_release() {
    let mut vm = new_rendered_test_vm(
        "https://pointer-active.test/",
        r#"<!doctype html><style>
          #label, #inner { display: block; width: 180px; height: 45px }
          #control { --pressed: no } #control:active { --pressed: yes }
        </style>
        <body style="margin:0">
        <label id="label" for="control"><span id="inner">Toggle</span></label>
        <input id="control" type="checkbox"><button>Next</button>"#,
    );
    vm.eval(
        r#"
        const control = document.getElementById('control');
        const states = [];
        for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
          document.addEventListener(type, event => {
            if (event.target === control) return;
            states.push([type, [...document.querySelectorAll('[id]:active')].map(e => e.id),
              getComputedStyle(control).getPropertyValue('--pressed').trim()]);
          });
        }
    "#,
    )
    .unwrap();
    vm.dispatch_mouse_event_at_point(40.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    vm.dispatch_mouse_event_at_point(40.0, 20.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .unwrap();
    let rows = vm.eval("JSON.stringify(states)").unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&rows).unwrap(),
        serde_json::json!([
            ["pointerdown", ["label", "inner", "control"], "yes"],
            ["mousedown", ["label", "inner", "control"], "yes"],
            ["pointerup", [], "no"],
            ["mouseup", [], "no"],
            ["click", [], "no"],
        ]),
    );
    assert_eq!(
        vm.eval("control.checked && control.matches(':hover')")
            .unwrap(),
        "true"
    );
}

#[test]
fn pointer_active_is_cleared_on_tab_cancellation_and_removal() {
    let mut vm = new_rendered_test_vm(
        "https://pointer-active-reset.test/",
        r#"<!doctype html><body style="margin:0">
        <button id="button" style="position:absolute;left:0;top:0;width:200px;height:60px">First</button>
        <button style="margin-left:220px">Second</button>"#,
    );
    vm.dispatch_mouse_event_at_point(40.0, 20.0, "mousedown", 2, Some(2), 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("!document.querySelector(':active')").unwrap(),
        "true"
    );
    vm.dispatch_mouse_event_at_point(40.0, 20.0, "mouseup", 2, Some(0), 0.0, 0.0)
        .unwrap();

    for reason in ["tab", "lost", "removal"] {
        vm.dispatch_mouse_event_at_point(40.0, 20.0, "mousedown", 0, Some(1), 0.0, 0.0)
            .unwrap();
        assert_eq!(
            vm.eval("document.getElementById('button').matches(':active')")
                .unwrap(),
            "true",
            "{reason}"
        );
        match reason {
            "tab" => {
                vm.dispatch_key_event("keydown", "Tab", "Tab", "", 0, false, false)
                    .unwrap();
                vm.dispatch_key_event("keyup", "Tab", "Tab", "", 0, false, false)
                    .unwrap();
            }
            "lost" => {
                vm.dispatch_mouse_event_at_point(40.0, 20.0, "mousemove", -1, Some(0), 0.0, 0.0)
                    .unwrap();
            }
            _ => {
                vm.eval("const target = document.getElementById('button'); target.remove(); document.body.append(target)").unwrap();
            }
        }
        assert_eq!(
            vm.eval("!document.querySelector(':active')").unwrap(),
            "true",
            "{reason}"
        );
        vm.dispatch_mouse_event_at_point(40.0, 20.0, "mouseup", 0, Some(0), 0.0, 0.0)
            .unwrap();
    }
}

#[test]
fn mouse_clicks_and_contextmenu_use_pointer_event_defaults() {
    let mut vm = click_test_vm();
    for (button, pressed) in [(0, 1), (1, 4), (2, 2)] {
        vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", button, Some(pressed), 0.0, 0.0)
            .expect("trusted mouse press");
        vm.dispatch_mouse_event_at_point(100.0, 30.0, "mouseup", button, Some(0), 0.0, 0.0)
            .expect("trusted mouse release");
    }
    assert_eq!(
        click_rows(&mut vm),
        serde_json::json!([
            ["click", "PointerEvent", true, "mouse", 1, 0, 1, true],
            ["auxclick", "PointerEvent", true, "mouse", 1, 1, 1, true],
            ["contextmenu", "PointerEvent", true, "mouse", 1, 2, 0, true],
            ["auxclick", "PointerEvent", true, "mouse", 1, 2, 1, true],
        ]),
    );
}

#[test]
fn activation_coordinates_floor_without_moving_the_pointer_or_its_relative_offset() {
    let mut vm = click_test_vm();
    vm.eval(
        r#"
        document.getElementById("button").style.border = "none";
        const point = e => [e.screenX, e.screenY, e.clientX, e.clientY, e.x, e.y,
                            e.pageX, e.pageY, e.offsetX, e.offsetY];
        const positions = [];
        for (const type of ['pointerup', 'click', 'auxclick', 'contextmenu']) {
            document.addEventListener(type, e => positions.push([type, ...point(e)]));
        }
        'ready'
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    for (button, pressed) in [(0, 1), (1, 4), (2, 2)] {
        for (kind, buttons) in [("mousedown", pressed), ("mouseup", 0)] {
            vm.dispatch_mouse_event_at_point(20.75, 10.25, kind, button, Some(buttons), 0.0, 0.0)
                .unwrap();
        }
    }
    assert_eq!(
        vm.eval(
            r#"
        const up = [20.75,10.25,20.75,10.25,20.75,10.25,20.75,10.25,20.75,10.25];
        const activation = [20,10,20,10,20,10,20,10,21,10];
        positions.length === 7 && positions.every(([type, ...actual]) =>
            JSON.stringify(actual) === JSON.stringify(type === 'pointerup' ? up : activation))
        "#
        )
        .unwrap(),
        "true"
    );
    // Redispatch clears isTrusted, but must not change the original point.
    assert_eq!(
        vm.eval(
            r#"
        const again = clicks[0];
        new EventTarget().dispatchEvent(again);
        const synthetic = new PointerEvent('click', {clientX:20.75,clientY:10.25});
        JSON.stringify([again.isTrusted,again.clientX,again.offsetX,synthetic.x,synthetic.pageY])
        "#
        )
        .unwrap(),
        "[false,20,20,20.75,10.25]"
    );
}

#[test]
fn pen_clicks_keep_pointer_identity_but_reset_device_properties() {
    let mut vm = click_test_vm();
    for (button, pressed, pointer_id) in [(0, 1, 17), (1, 4, 23), (2, 2, 31)] {
        for (event, buttons) in [("mousedown", pressed), ("mouseup", 0)] {
            vm.dispatch_mouse_event_at_point_with_pointer(
                100.0,
                30.0,
                event,
                button,
                Some(buttons),
                2,
                0.0,
                0.0,
                RendererPointerEventProperties {
                    pointer_id,
                    pointer_type: "pen".to_owned(),
                    is_primary: true,
                    pressure: 0.75,
                    tangential_pressure: -0.25,
                    tilt_x: 12.0,
                    tilt_y: -8.0,
                    twist: 45.0,
                },
            )
            .unwrap();
        }
    }
    assert_eq!(
        click_rows(&mut vm),
        serde_json::json!([
            ["click", "PointerEvent", true, "pen", 17, 0, 2, true],
            ["dblclick", "MouseEvent", true, null, null, 0, 2, true],
            ["auxclick", "PointerEvent", true, "pen", 23, 1, 2, true],
            ["contextmenu", "PointerEvent", true, "pen", 31, 2, 0, true],
            ["auxclick", "PointerEvent", true, "pen", 31, 2, 2, true],
        ]),
    );
}

#[test]
fn touch_click_keeps_the_released_pointer_id() {
    let mut vm = click_test_vm();
    vm.eval("document.addEventListener('pointerup', event => window.released = event)")
        .unwrap();
    vm.dispatch_touch_event_at_point(100.0, 30.0, "touchstart", false)
        .unwrap();
    vm.dispatch_touch_event_at_points(&[], "touchend", false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            clicks.length === 1 && clicks[0].type === "click" &&
            clicks[0].pointerType === "touch" && clicks[0].pointerId === released.pointerId
            "#,
        )
        .unwrap(),
        "true",
    );
}

fn tap_at(vm: &mut StandaloneScriptVmHarness, x: f64) {
    vm.dispatch_touch_event_at_point(x, 30.0, "touchstart", false)
        .unwrap();
    vm.dispatch_touch_event_at_points(&[], "touchend", false)
        .unwrap();
}

#[test]
fn touch_click_keeps_the_capture_target_after_pointerup_releases_it() {
    for (capture, prevent_down, mouse) in [
        ("group", false, "mousedown@pad mouseup@pad "),
        ("other", true, ""),
    ] {
        let mut vm = new_rendered_test_vm(
            "https://touch-click.test/",
            r#"<!doctype html><div id="group"><div id="pad" style="height:60px"></div></div><div id="other"></div>"#,
        );
        vm.eval(&format!(
            r#"
            const log = [];
            const capture = document.getElementById('{capture}');
            for (const type of ['pointerdown', 'pointerup', 'lostpointercapture',
                                'touchend', 'mousedown', 'mouseup', 'click']) {{
                document.addEventListener(type, event => log.push(type + '@' + event.target.id));
            }}
            document.addEventListener('pointerdown', event => {{
                capture.setPointerCapture(event.pointerId);
                if ({prevent_down}) event.preventDefault();
            }});
            capture.addEventListener('pointerup', event => capture.releasePointerCapture(event.pointerId));
            "ready"
            "#,
        ))
        .unwrap();
        tap_at(&mut vm, 50.0);
        assert_eq!(
            vm.eval("log.join(' ')").unwrap(),
            format!(
                "pointerdown@pad pointerup@{capture} lostpointercapture@{capture} touchend@pad {mouse}click@{capture}"
            ),
        );
    }
}

#[test]
fn uncaptured_touch_click_uses_the_common_ancestor_of_the_pointer_targets() {
    let mut vm = new_rendered_test_vm(
        "https://touch-click.test/",
        r#"<!doctype html><style>body {margin:0} #group > div {display:inline-block;width:100px;height:60px}</style>
        <div id="group"><div id="first"></div><div id="second"></div></div>"#,
    );
    vm.eval(
        r#"
        const log = [];
        document.addEventListener('pointerdown', event => event.target.releasePointerCapture(event.pointerId));
        for (const type of ['pointerdown', 'pointerup', 'mousedown', 'mouseup', 'click']) {
            document.addEventListener(type, event => log.push(type + '@' + event.target.id));
        }
        "ready"
        "#,
    )
    .unwrap();
    for (name, x) in [("touchstart", 96.), ("touchend", 104.)] {
        vm.dispatch_touch_event_at_point(x, 30., name, false)
            .unwrap();
    }
    assert_eq!(
        vm.eval("log.join(' ')").unwrap(),
        "pointerdown@first pointerup@second mousedown@second mouseup@second click@group"
    );
}

fn touch_word_vm() -> (StandaloneScriptVmHarness, f64) {
    let mut vm = new_rendered_test_vm(
        "https://touch-word.test/",
        r#"<!doctype html><body style="margin:0;font:32px/60px monospace"><span id="word">🌿 middle end</span></body>"#,
    );
    let x = vm
        .eval(
            r#"
            window.events = [];
            for (const type of ["selectstart", "click"]) {
                document.addEventListener(type, e => events.push(type), true);
            }
            // The contact stays on its original target even if selectstart detaches it.
            word.addEventListener("touchend", e => events.push(e.type));
            const rect = word.getBoundingClientRect();
            String(rect.left + rect.width / 2)
            "#,
        )
        .unwrap()
        .parse()
        .unwrap();
    (vm, x)
}

fn fire_long_press(vm: &mut ScriptVm) {
    let deadline = vm.next_timeout_deadline().expect("pending long press");
    vm.promote_due_timeouts(deadline);
    assert!(
        vm.run_next_timeout_for_test()
            .unwrap()
            .consumed_ready_timer()
    );
}

#[test]
fn long_press_selects_the_original_word_before_touchend() {
    let (mut vm, x) = touch_word_vm();
    vm.eval(
        r#"word.addEventListener("selectstart", e => {
        events.push(e.target === word.firstChild && e.cancelable);
        word.style.marginLeft = "300px";
        word.style.fontSize = "52px";
    })"#,
    )
    .unwrap();
    vm.dispatch_touch_event_at_point(x, 30.0, "touchstart", false)
        .unwrap();
    let deadline = vm.next_timeout_deadline().unwrap();
    vm.dispatch_touch_event_at_point(x + 1.0, 30.0, "touchmove", false)
        .unwrap();
    assert_eq!(vm.next_timeout_deadline(), Some(deadline));
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "");
    fire_long_press(&mut vm);
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "middle");
    vm.dispatch_touch_event_at_points(&[], "touchend", false)
        .unwrap();
    assert_eq!(
        vm.eval("events.join()").unwrap(),
        "selectstart,true,touchend"
    );
    assert_eq!(vm.eval("String(getSelection())").unwrap(), "middle");
}

#[test]
fn long_press_rechecks_selectability_and_respects_canceled_selectstart() {
    for listener in [
        "e.preventDefault()",
        "word.remove()",
        "word.style.userSelect = 'none'",
        "word.textContent = 'new text'",
    ] {
        let (mut vm, x) = touch_word_vm();
        vm.eval(&format!(
            "word.addEventListener('selectstart', e => {{ {listener} }})"
        ))
        .unwrap();
        vm.dispatch_touch_event_at_point(x, 30.0, "touchstart", false)
            .unwrap();
        fire_long_press(&mut vm);
        vm.dispatch_touch_event_at_points(&[], "touchend", false)
            .unwrap();
        assert_eq!(
            vm.eval("events.join()").unwrap(),
            "selectstart,touchend",
            "{listener}"
        );
        assert_eq!(vm.eval("String(getSelection())").unwrap(), "", "{listener}");
    }
    let (mut vm, x) = touch_word_vm();
    vm.dispatch_touch_event_at_point(x, 30.0, "touchstart", false)
        .unwrap();
    vm.eval("word.style.userSelect = 'none'").unwrap();
    fire_long_press(&mut vm);
    assert_eq!(vm.eval("events.join() + getSelection()").unwrap(), "");
}

#[test]
fn long_press_is_disarmed_when_the_tap_ends_or_is_abandoned() {
    use crate::runtime::RendererTouchPoint;
    for action in [
        "touchend",
        "touchcancel",
        "touchmove",
        "multitouch",
        "preventDefault",
    ] {
        let (mut vm, x) = touch_word_vm();
        if action == "preventDefault" {
            vm.eval(
                "word.addEventListener('touchstart', e => e.preventDefault(), {passive:false})",
            )
            .unwrap();
        }
        vm.dispatch_touch_event_at_point(x, 30.0, "touchstart", false)
            .unwrap();
        match action {
            "multitouch" => vm
                .dispatch_touch_event_at_points(
                    &[RendererTouchPoint { id: 1, x, y: 30.0 }],
                    "touchstart",
                    false,
                )
                .unwrap(),
            "touchmove" => vm
                .dispatch_touch_event_at_point(x + 50.0, 30.0, action, false)
                .unwrap(),
            "preventDefault" => {
                assert!(vm.next_timeout_deadline().is_none());
                continue;
            }
            _ => vm
                .dispatch_touch_event_at_points(&[], action, false)
                .unwrap(),
        };
        assert!(vm.next_timeout_deadline().is_none(), "{action}");
        if action == "touchend" {
            assert_eq!(vm.eval("events.join()").unwrap(), "touchend,click");
        }
    }
}

#[test]
fn canceled_touch_pointerdown_keeps_double_click_without_compat_mouse_events() {
    let mut vm = click_test_vm();
    vm.eval(
        r#"
        document.addEventListener("pointerdown", e => e.preventDefault());
        document.addEventListener("click", e => e.preventDefault());
        for (const type of ["mousedown", "mouseup"]) {
            document.addEventListener(type, event => clicks.push(event));
        }
        "#,
    )
    .unwrap();
    tap_at(&mut vm, 100.0);
    tap_at(&mut vm, 102.0);
    assert_eq!(
        vm.eval(r#"clicks.map(e => e.type + e.detail).join(",")"#)
            .unwrap(),
        "click1,click2,dblclick2",
    );
    assert_eq!(
        vm.eval(
            r#"clicks[2].isTrusted && clicks[2].constructor === MouseEvent &&
            clicks[2].target === document.getElementById("button") && clicks[2].clientX === 102"#
        )
        .unwrap(),
        "true",
    );
}

#[test]
fn touch_click_count_restarts_on_distance_cancel_expiration_and_target_change() {
    let mut vm = new_rendered_test_vm(
        "https://touch-click.test/",
        r#"<!doctype html><style>
            button { position: absolute; top: 0; width: 200px; height: 60px }
            #first { left: 0 } #second { left: 200px }
        </style><button id=first>One</button><button id=second>Two</button>"#,
    );
    vm.eval(
        r#"
        window.clicks = [];
        for (const type of ["click", "dblclick"]) {
            document.addEventListener(type, event => clicks.push(event));
        }
    "#,
    )
    .unwrap();
    tap_at(&mut vm, 50.0);
    tap_at(&mut vm, 100.0);
    vm.dispatch_touch_event_at_point(100.0, 30.0, "touchstart", false)
        .unwrap();
    vm.dispatch_touch_event_at_points(&[], "touchcancel", false)
        .unwrap();
    tap_at(&mut vm, 100.0);
    {
        let mut host = vm._context_host.borrow_mut();
        let Some(crate::script_vm::TouchTapState::Clicked { at, .. }) = &mut host.touch_tap else {
            panic!("expected a completed tap");
        };
        *at -= std::time::Duration::from_secs(2);
    }
    tap_at(&mut vm, 100.0);
    tap_at(&mut vm, 198.0);
    tap_at(&mut vm, 202.0);
    assert_eq!(
        vm.eval(r#"clicks.map(e => e.target.id + e.detail).join(",")"#)
            .unwrap(),
        "first1,first1,first1,first1,first1,second1",
    );
}

#[test]
fn consecutive_touch_clicks_restart_after_a_triple_tap_or_distant_press() {
    let mut vm = click_test_vm();
    vm.eval(
        r#"
        for (const type of ["mousedown", "mouseup"]) {
            document.addEventListener(type, event => clicks.push(event));
        }
    "#,
    )
    .unwrap();
    for x in [100.0, 120.0, 120.0, 120.0, 141.0] {
        tap_at(&mut vm, x);
    }
    assert_eq!(
        vm.eval(r#"clicks.map(e => e.type + e.detail).join(",")"#)
            .unwrap(),
        concat!(
            "mousedown1,mouseup1,click1,mousedown2,mouseup2,click2,dblclick2,",
            "mousedown3,mouseup3,click3,mousedown1,mouseup1,click1,mousedown1,mouseup1,click1"
        ),
    );
}

#[cfg(feature = "devtools")]
#[test]
fn native_clicks_do_not_reuse_presses_after_a_move_reports_no_held_buttons() {
    let mut vm = new_storage_html_test_vm("https://chorded-reset.test/audit.html");
    vm.eval(
        r#"
        document.body.innerHTML='<div style="position:fixed;left:0;top:0;width:200px;height:200px"></div>';
        globalThis.activations=[];
        for(const type of ['click','auxclick']) window.addEventListener(type,event=>activations.push(event.type));
        'ready'
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    for (event, button, buttons) in [
        ("mousedown", 0, 1),
        ("mousedown", 1, 5),
        ("mousemove", -1, 0),
        ("mouseup", 1, 0),
        ("mouseup", 0, 0),
    ] {
        vm.dispatch_mouse_event_at_point(80.0, 80.0, event, button, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(vm.eval("JSON.stringify(activations)").unwrap(), "[]");
}

#[test]
fn disabled_controls_bound_the_trusted_mouse_event_path_before_capture() {
    let mut vm = new_rendered_test_vm(
        "https://disabled-mouse-events.test/",
        r#"<!doctype html><body style="margin:0">
        <button disabled style="display:block;border:0;padding:0;width:200px;height:60px">
          <span id="child" style="display:block;width:200px;height:60px">Item</span>
        </button>"#,
    );
    vm.eval(
        r#"
        const target = document.getElementById('child');
        const control = target.parentElement;
        const log = [];
        for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
            document.addEventListener(type, () => log.push('capture:' + type), true);
            control.addEventListener(type, () => log.push('bubble:' + type));
        }
        for (const type of ['mousedown', 'mouseup', 'click']) {
            target.addEventListener(type, e => {
                if (!e.isTrusted) return;
                if (type === 'click') control.disabled = false;
                log.push(type + ':' + e.composedPath().map(node => node.id).join(','));
            });
        }
    "#,
    )
    .unwrap();
    for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        vm.dispatch_mouse_event_at_point(100.0, 30.0, event, 0, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(
        vm.eval("log.join('|')").unwrap(),
        concat!(
            "capture:pointerdown|bubble:pointerdown|mousedown:child|",
            "capture:pointerup|bubble:pointerup|mouseup:child|click:child"
        )
    );
    assert_eq!(
        vm.eval(
            r#"
            log.length = 0;
            control.disabled = true;
            control.dispatchEvent(new MouseEvent('mousedown', {bubbles:true}));
            target.click();
            log.join('|')
        "#
        )
        .unwrap(),
        "capture:mousedown|bubble:mousedown|capture:click|bubble:click"
    );
}

#[test]
fn disabled_fieldsets_receive_clicks_without_enabling_their_controls() {
    let mut vm = new_rendered_test_vm(
        "https://fieldset-click.test/",
        r#"<!doctype html><body style="margin:0">
        <fieldset id="group" disabled tabindex="0" style="margin:0;width:200px;height:60px">
          <legend hidden><button id="allowed"></button></legend>
          <button hidden id="blocked"></button>
        </fieldset>"#,
    );
    vm.eval(
        r#"
        const fieldset = document.querySelector('fieldset');
        const log = [];
        document.body.addEventListener('click', e => log.push(e.target.id + ':' + e.pointerType));
        fieldset.click();
        document.getElementById('allowed').click();
        document.getElementById('blocked').click();
    "#,
    )
    .unwrap();
    for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        vm.dispatch_mouse_event_at_point(100.0, 30.0, event, 0, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    tap_at(&mut vm, 100.0);
    assert_eq!(
        vm.eval("log.join(',')").unwrap(),
        "group:,allowed:,group:mouse,group:touch"
    );
    assert_eq!(
        vm.eval("fieldset.matches(':disabled') && document.activeElement !== fieldset")
            .unwrap(),
        "true"
    );
}

#[test]
fn label_click_keeps_the_pointer_source_and_click_count() {
    let mut vm = new_rendered_test_vm(
        "https://label-pointer.test/",
        r#"<!doctype html><body style="margin:0">
<label id="label" for="control"><span id="text" style="display:block;width:200px;height:60px">Toggle</span></label>
<input id="control" type="checkbox">"#,
    );
    vm.eval(
        r#"
        window.clicks = [];
        document.addEventListener('click', event => clicks.push([
            event.target.id, event.pointerType, event.pointerId, event.isPrimary,
            event.detail, event.isTrusted, event.clientX, event.clientY
        ]));
    "#,
    )
    .unwrap();
    for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        vm.dispatch_mouse_event_at_point_with_pointer(
            100.0,
            30.0,
            event,
            0,
            Some(buttons),
            2,
            0.0,
            0.0,
            RendererPointerEventProperties {
                pointer_id: 17,
                pointer_type: "pen".to_owned(),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let rows = vm
        .eval("document.getElementById('label').click(); JSON.stringify(clicks)")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&rows).unwrap(),
        serde_json::json!([
            ["text", "pen", 17, false, 2, true, 100, 30],
            ["control", "pen", 17, false, 2, true, 100, 30],
            ["label", "", -1, false, 0, false, 0, 0],
            ["control", "", -1, false, 0, false, 0, 0],
        ]),
    );
}

fn range_drag_vm() -> StandaloneScriptVmHarness {
    let mut vm = new_rendered_test_vm(
        "https://range-drag.test/",
        r#"<!doctype html><style>
        input { position:absolute; top:0; left:0; margin:0; width:200px; height:20px }
        </style><body><rangegroup><input type=range min=10 max=110 step=10 value=10>
        <fieldset disabled></fieldset></rangegroup>"#,
    );
    vm.eval(
        r#"
        const group = document.querySelector('rangegroup');
        const range = document.querySelector('input');
        const events = [];
        for (const type of ['input', 'change']) {
          group.addEventListener(type, e => {
            events.push([e.type, range.value, group.matches(':disabled')].join(':'));
          });
        }
        "#,
    )
    .unwrap();
    vm
}

fn range_pointer(vm: &mut StandaloneScriptVmHarness, kind: &str, x: f64) {
    let button = if kind == "mousemove" { -1 } else { 0 };
    let buttons = i32::from(kind != "mouseup");
    vm.dispatch_mouse_event_at_point(x, 10.0, kind, button, Some(buttons), 0.0, 0.0)
        .unwrap();
}

#[test]
fn range_drag_reports_step_changes_and_commits_once_on_release() {
    let mut vm = range_drag_vm();
    range_pointer(&mut vm, "mousedown", 20.0);
    range_pointer(&mut vm, "mousemove", 22.0);
    range_pointer(&mut vm, "mousemove", 180.0);
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "input:20:false|input:100:false"
    );
    range_pointer(&mut vm, "mouseup", 180.0);
    assert_eq!(
        vm.eval("range.blur(); events.join('|')").unwrap(),
        "input:20:false|input:100:false|change:100:false"
    );
}

#[test]
fn range_drag_disable_commits_synchronously_but_a_move_cancels_the_drag() {
    let mut vm = range_drag_vm();
    range_pointer(&mut vm, "mousedown", 100.0);
    assert_eq!(
        vm.eval("range.disabled = true; events.join('|')").unwrap(),
        "input:60:false|change:60:true"
    );
    range_pointer(&mut vm, "mouseup", 100.0);
    assert_eq!(
        vm.eval("range.disabled = false; events.splice(0).length")
            .unwrap(),
        "2"
    );

    range_pointer(&mut vm, "mousedown", 180.0);
    vm.eval("const field = group.lastElementChild; field.moveBefore(range, null); group.moveBefore(range, field);").unwrap();
    range_pointer(&mut vm, "mousemove", 20.0);
    range_pointer(&mut vm, "mouseup", 20.0);
    assert_eq!(vm.eval("events.join('|')").unwrap(), "input:100:false");
}

#[test]
fn range_drag_honors_cancellation_and_inline_direction() {
    let mut vm = range_drag_vm();
    vm.eval("range.addEventListener('mousedown', e => e.preventDefault(), {once:true})")
        .unwrap();
    range_pointer(&mut vm, "mousedown", 20.0);
    range_pointer(&mut vm, "mouseup", 20.0);
    assert_eq!(vm.eval("events.length").unwrap(), "0");
    vm.eval("range.dir = 'rtl'").unwrap();
    range_pointer(&mut vm, "mousedown", 20.0);
    range_pointer(&mut vm, "mouseup", 20.0);
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "input:100:false|change:100:false"
    );
}
