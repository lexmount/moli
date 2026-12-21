use super::*;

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
        globalThis.nativeCaptureReceiver = document.implementation.createHTMLDocument('').createElement('select');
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
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "nativeCaptureReceiver").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        assert!(value.is_proxy(), "fixture must exercise a native Proxy");
        let object = v8::Local::<v8::Object>::try_from(value).unwrap();
        assert!(crate::web_api_interfaces::Element::is_instance(
            scope, object
        ));
        Ok(())
    })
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
fn escape_ends_native_drag_before_keyboard_and_mouse_input_resume() {
    let mut vm = new_rendered_test_vm(
        "https://drag-escape.test/",
        r#"
        <style>body{margin:0;user-select:none}div{width:160px;height:160px}</style>
        <div draggable="true">source</div>"#,
    );
    vm.eval(r#"
        globalThis.dragLog = [];
        for (const type of ['dragstart','dragend','drop','keydown','keyup','pointerup','mouseup','click']) {
            document.addEventListener(type, event => {
                if (type === 'dragstart') event.dataTransfer.setData('text/plain', 'drag');
                const detail = type === 'dragend' ? ':' + event.target.localName + ':' + event.dataTransfer.dropEffect :
                    type.startsWith('key') ? ':' + event.key : '';
                dragLog.push(type + detail);
            });
        }
        'ready'
    "#).unwrap();
    vm.publish_layout_for_test().unwrap();
    for (name, x, button, held) in [
        ("mousemove", 80.0, -1, 0),
        ("mousedown", 80.0, 0, 1),
        ("mousemove", 100.0, 0, 1),
    ] {
        vm.dispatch_mouse_event_at_point(x, 80.0, name, button, Some(held), 0.0, 0.0)
            .unwrap();
    }
    for (kind, key) in [("keydown", "a"), ("keyup", "a"), ("keydown", "Escape")] {
        vm.dispatch_key_event(
            kind,
            key,
            if key == "a" { "KeyA" } else { "Escape" },
            "",
            0,
            false,
            false,
        )
        .unwrap();
    }
    assert_eq!(
        vm.eval("dragLog.join()").unwrap(),
        "dragstart,dragend:div:none"
    );
    vm.dispatch_mouse_event_at_point(100.0, 80.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .unwrap();
    vm.dispatch_key_event("keydown", "b", "KeyB", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("dragLog.join()").unwrap(),
        "dragstart,dragend:div:none,pointerup,mouseup,keydown:b"
    );
}
