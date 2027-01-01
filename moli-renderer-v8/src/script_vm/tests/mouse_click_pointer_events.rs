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
        ]),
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
    let Some(crate::script_vm::TouchTapState::Clicked { at, .. }) = &mut vm.touch_tap else {
        panic!("expected a completed tap");
    };
    *at -= std::time::Duration::from_secs(2);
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
