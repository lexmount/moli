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
