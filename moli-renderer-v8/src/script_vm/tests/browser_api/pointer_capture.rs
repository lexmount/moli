use super::*;

#[cfg(feature = "devtools")]
#[test]
fn touch_capture_follows_boundary_events_and_can_be_released_during_got() {
    let mut vm = new_rendered_test_vm(
        "https://touch-capture-order.test/",
        r#"<!doctype html><div id="start" style="width:150px;height:150px"></div><div id="other"></div>"#,
    );
    vm.eval(
        r#"
        const start = document.getElementById('start');
        const other = document.getElementById('other');
        const log = [];
        for (const element of [start, other]) {
            for (const type of ['pointerover', 'pointerenter', 'pointerdown', 'gotpointercapture',
                                'pointermove', 'lostpointercapture', 'pointerout', 'pointerup']) {
                element.addEventListener(type, event => {
                    log.push(type + '@' + element.id + ':' + element.hasPointerCapture(event.pointerId));
                });
            }
        }
        start.addEventListener('pointerdown', event => other.setPointerCapture(event.pointerId));
        other.addEventListener('gotpointercapture', event => other.releasePointerCapture(event.pointerId));
        start.addEventListener('touchmove', event => log.push('touchmove@' + event.changedTouches[0].target.id));
        'ready'
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    for (name, x) in [("touchstart", 60.), ("touchmove", 62.), ("touchend", 62.)] {
        vm.dispatch_touch_event_at_point(x, 60., name, false)
            .unwrap();
    }
    assert_eq!(
        vm.eval("log.join(' ')").unwrap(),
        concat!(
            "pointerover@start:false pointerenter@start:false pointerdown@start:true ",
            "pointerout@start:false pointerover@other:true pointerenter@other:true ",
            "gotpointercapture@other:true pointermove@other:false touchmove@start ",
            "lostpointercapture@other:false pointerout@other:false ",
            "pointerover@start:false pointerenter@start:false pointerup@start:false pointerout@start:false",
        )
    );
}

#[tokio::test]
async fn pointer_capture_arguments_use_native_receiver_and_webidl_conversion() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://pointer-capture-arguments.test/",
        &loader,
    );
    vm.eval(
        r#"
        if (!document.documentElement) document.appendChild(document.createElement('html'));
        if (!document.body) document.documentElement.appendChild(document.createElement('body'));
        const frame = document.body.appendChild(document.createElement('iframe'));
        frame.id = 'child'; frame.srcdoc = '<head></head><body></body>'; void frame.contentWindow;
        'ready'
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_child_frame_task_executor_turn(
            ChildFrameSemanticTurnKind::RealmMaterialization,
            &loader
        )
        .await
        .unwrap()
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 128)
        .await
        .unwrap();
    let source = format!(
        "{}; globalThis.__captureResults = __pointerCaptureProbe([globalThis, document.getElementById('child').contentWindow]); __captureResults.complete",
        include_str!("pointer_capture.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "true", "{}",
        vm.eval("JSON.stringify({errors:__captureResults.errors,failures:__captureResults.rows.filter(row=>Object.values(row.checks).some(value=>value!==true))})").unwrap());
}

#[cfg(feature = "devtools")]
#[test]
fn pointer_capture_queries_pending_target_before_native_dispatch() {
    let mut vm = new_rendered_test_vm(
        "https://pointer-capture-pending-query.test/",
        r#"<html><body><div id="first" style="position:absolute;left:40px;top:40px;width:120px;height:120px">first</div><div id="second" style="position:absolute;left:220px;top:40px;width:120px;height:120px">second</div></body></html>"#,
    );
    let source = format!(
        "{}; globalThis.__captureResults = __installPointerCaptureStateProbe(document.getElementById('first'), document.getElementById('second')); 'ready'",
        include_str!("pointer_capture.js"),
    );
    vm.eval(&source).unwrap();
    vm.publish_layout_for_test().unwrap();
    for (kind, x, button) in [
        ("mousedown", 80.0, 0),
        ("mousemove", 82.0, -1),
        ("mousemove", 84.0, -1),
        ("mousemove", 86.0, -1),
        ("mouseup", 86.0, 0),
    ] {
        vm.dispatch_mouse_event_at_point(x, 80.0, kind, button, None, 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(vm.eval("__captureResults.errors.length === 0 && __captureResults.rows.every(row=>Object.values(row.checks).every(value=>value===true))").unwrap(), "true", "{}", vm.eval("JSON.stringify(__captureResults)").unwrap());
    assert_eq!(
        vm.eval("__captureResults.events.join('|')").unwrap(),
        "pointerdown@first|gotpointercapture@first|pointermove@first|lostpointercapture@first|gotpointercapture@second|pointermove@second|lostpointercapture@second|pointermove@first|pointerup@first"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn native_drag_uses_html_draggable_state_when_pressing_svg() {
    for (attribute_value, expected_source) in [("false", ""), ("TrUe", "outer")] {
        let html = format!(
            r#"<!doctype html>
<style>body {{ margin: 0; user-select: none }}</style>
<div id="outer" draggable="{attribute_value}">
  <svg width="200" height="160" draggable="true">
    <rect width="200" height="160" fill="green"></rect>
  </svg>
</div>"#
        );
        let mut vm = new_rendered_test_vm("https://drag-html-state.test/", &html);
        vm.eval(
            r#"
globalThis.dragSources = [];
document.addEventListener('dragstart', event => {
  dragSources.push(event.target.id || event.target.localName);
  event.preventDefault();
});
"#,
        )
        .unwrap();
        vm.publish_layout_for_test().unwrap();
        for (kind, x, button, buttons) in [
            ("mousemove", 80.0, -1, 0),
            ("mousedown", 80.0, 0, 1),
            ("mousemove", 96.0, 0, 1),
            ("mouseup", 96.0, 0, 0),
        ] {
            vm.dispatch_mouse_event_at_point(x, 80.0, kind, button, Some(buttons), 0.0, 0.0)
                .unwrap();
        }
        assert_eq!(vm.eval("dragSources.join(',')").unwrap(), expected_source);
    }
}

#[cfg(feature = "devtools")]
#[test]
fn cancelled_pointerdown_suppresses_compatibility_mouse_events_until_last_release() {
    let mut vm = new_rendered_test_vm(
        "https://pointer-buttons.test/",
        r#"<div id="first" style="position:fixed;inset:0"></div>"#,
    );
    vm.eval(
        r#"
        globalThis.__compatibilityMouseEvents = [];
        const first = document.getElementById('first');
        first.addEventListener('pointerdown', event => event.preventDefault());
        for (const type of ['mousedown', 'mouseup', 'mousemove']) {
            first.addEventListener(type, event => __compatibilityMouseEvents.push(`${type}:${event.buttons}`));
        }
        'ready'
        "#,
    )
    .unwrap();
    for (event, button, buttons) in [
        ("mousedown", 0, 1),
        ("mousedown", 2, 3),
        ("mouseup", 2, 1),
        ("mousemove", -1, 1),
        ("mouseup", 0, 0),
        ("mousemove", -1, 0),
    ] {
        vm.dispatch_mouse_event_at_point(80.0, 80.0, event, button, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(
        vm.eval("__compatibilityMouseEvents.join('|')").unwrap(),
        "mousemove:0"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn chorded_button_changes_dispatch_moves_and_retain_pointer_capture() {
    let mut vm = new_rendered_test_vm(
        "https://pointer-buttons.test/",
        r#"<div id="first" style="position:fixed;inset:0"></div>"#,
    );
    vm.eval(
        r#"
        const target = document.getElementById("first");
        globalThis.chord = [];
        for (const type of ["pointerdown","pointermove","pointerup","lostpointercapture"]) {
            target.addEventListener(type, event => {
                if (type === "pointerdown") target.setPointerCapture(event.pointerId);
                chord.push(type + ":" + event.buttons);
            });
        }
        true
    "#,
    )
    .unwrap();
    for (event, button, buttons) in [
        ("mousedown", 0, 1),
        ("mousedown", 2, 3),
        ("mouseup", 0, 2),
        ("mouseup", 2, 0),
    ] {
        vm.dispatch_mouse_event_at_point(80.0, 80.0, event, button, Some(buttons), 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(
        vm.eval("chord.join('|')").unwrap(),
        "pointerdown:1|pointermove:3|pointermove:2|pointerup:0|lostpointercapture:0"
    );
}
