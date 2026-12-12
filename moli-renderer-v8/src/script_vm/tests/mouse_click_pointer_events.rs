use super::*;

#[test]
fn mouse_input_dispatches_click_and_auxclick_as_mouse_pointer_events() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-click-pointer-events.test/",
        r#"<html><body style="margin:0"><button id=button style="position:absolute;left:0;top:0;width:200px;height:60px">target</button></body></html>"#,
    );
    vm.eval(
        r#"
        window.__clicks = [];
        const describe = event => [
            event.type,
            Object.getPrototypeOf(event).constructor.name,
            event instanceof MouseEvent,
            event.pointerType,
            event.pointerId,
            event.isPrimary,
            event.width,
            event.height,
            event.pressure,
            event.tiltX,
            event.tiltY,
            event.twist,
            event.altitudeAngle,
            event.azimuthAngle,
            event.tangentialPressure,
            event.button,
            event.detail,
            event.isTrusted,
            event.getCoalescedEvents().length,
        ].join(":");
        for (const type of ["click", "auxclick"]) {
            document.addEventListener(type, event => window.__clicks.push(describe(event)), true);
        }
        "#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);

    for (button, pressed) in [(0, 1), (1, 4)] {
        vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", button, Some(pressed), 0.0, 0.0)
            .expect("trusted mouse press");
        vm.dispatch_mouse_event_at_point(100.0, 30.0, "mouseup", button, Some(0), 0.0, 0.0)
            .expect("trusted mouse release");
    }
    assert_eq!(
        vm.eval("JSON.stringify(window.__clicks)").unwrap(),
        r#"["click:PointerEvent:true:mouse:1:false:1:1:0:0:0:0:1.5707963267948966:0:0:0:1:true:0","auxclick:PointerEvent:true:mouse:1:false:1:1:0:0:0:0:1.5707963267948966:0:0:1:1:true:0"]"#,
    );
}
