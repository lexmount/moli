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
fn new_touch_contact_test_vm() -> StandaloneScriptVmHarness {
    new_rendered_test_vm(
        "https://touch-contact-updates.test/",
        r#"<html><body><div id="first" style="position:absolute;left:40px;top:40px;width:120px;height:120px">first</div><div id="second" style="position:absolute;left:220px;top:40px;width:120px;height:120px">second</div></body></html>"#,
    )
}

#[cfg(feature = "devtools")]
#[test]
fn contact_updates_preserve_existing_touches_and_emit_only_changed_contacts() {
    for first_id in [0, 11] {
        let mut vm = new_touch_contact_test_vm();
        vm.eval(
            r#"
            globalThis.__touchChanges = [];
            for (const type of ['pointerdown','pointermove','pointerup','touchstart','touchmove','touchend']) {
                document.addEventListener(type, e => __touchChanges.push({
                    type, target:e.target.id,
                    touches:e.touches ? Array.from(e.touches, t => t.identifier) : null,
                    changed:e.changedTouches ? Array.from(e.changedTouches, t => t.identifier) : null
                }));
            }
            'ready'
            "#,
        ).unwrap();
        let first = crate::runtime::RendererTouchPoint {
            id: first_id,
            x: 80.0,
            y: 80.0,
        };
        let second = crate::runtime::RendererTouchPoint {
            id: first_id + 1,
            x: 260.0,
            y: 80.0,
        };
        vm.dispatch_touch_contact_updates(&[first], "touchstart")
            .unwrap();
        vm.eval("__touchChanges.length = 0").unwrap();
        vm.dispatch_touch_contact_updates(&[second, first], "touchstart")
            .unwrap();
        assert_eq!(
            vm.eval("__touchChanges.map(e=>e.type+'@'+e.target).join('|')")
                .unwrap(),
            "pointerdown@second|touchstart@second"
        );
        assert_eq!(
            vm.eval("JSON.stringify(__touchChanges.find(e=>e.type==='touchstart').touches)")
                .unwrap(),
            format!("[{first_id},{}]", first_id + 1)
        );
        vm.eval("__touchChanges.length = 0").unwrap();
        vm.dispatch_touch_contact_updates(&[second], "touchmove")
            .unwrap();
        assert_eq!(vm.eval("__touchChanges.length").unwrap(), "0");
        vm.dispatch_touch_contact_updates(
            &[
                crate::runtime::RendererTouchPoint { x: 84.0, ..first },
                second,
            ],
            "touchmove",
        )
        .unwrap();
        assert_eq!(
            vm.eval("__touchChanges.map(e=>e.type+'@'+e.target).join('|')")
                .unwrap(),
            "pointermove@first|touchmove@first"
        );
        assert_eq!(
            vm.eval("JSON.stringify(__touchChanges.find(e=>e.type==='touchmove').changed)")
                .unwrap(),
            format!("[{first_id}]")
        );
        vm.eval("__touchChanges.length = 0").unwrap();
        vm.dispatch_touch_contact_updates(&[], "touchend").unwrap();
        assert_eq!(
            vm.eval("__touchChanges.map(e=>e.type+'@'+e.target).join('|')")
                .unwrap(),
            "pointerup@first|touchend@first|pointerup@second|touchend@second"
        );
        assert_eq!(vm.eval("JSON.stringify(__touchChanges.filter(e=>e.type==='touchend').map(e=>[e.touches,e.changed]))").unwrap(),
            format!("[[[{}],[{first_id}]],[[],[{}]]]", first_id + 1, first_id + 1));
    }
}

#[cfg(feature = "devtools")]
#[test]
fn contact_updates_on_move_can_start_an_additional_contact() {
    let mut vm = new_touch_contact_test_vm();
    vm.eval("globalThis.__downContacts = []; document.addEventListener('pointerdown', event => __downContacts.push(event.pointerId));")
        .unwrap();
    let first = crate::runtime::RendererTouchPoint {
        id: 0,
        x: 80.0,
        y: 80.0,
    };
    let second = crate::runtime::RendererTouchPoint {
        id: 11,
        x: 100.0,
        y: 80.0,
    };
    vm.dispatch_touch_contact_updates(&[first], "touchstart")
        .unwrap();
    vm.dispatch_touch_contact_updates(&[second], "touchmove")
        .unwrap();
    assert_eq!(vm.eval("new Set(__downContacts).size").unwrap(), "2");
    vm.dispatch_touch_event_at_points(&[first, second], "touchmove", false)
        .unwrap();
    vm.dispatch_touch_contact_updates(&[], "touchend").unwrap();
}

#[cfg(feature = "devtools")]
#[test]
fn cancelling_contacts_notifies_each_original_touch_target() {
    let mut vm = new_touch_contact_test_vm();
    vm.eval("globalThis.__cancelledTouches = []; document.addEventListener('touchcancel', e => __cancelledTouches.push([e.target.id,e.touches.length,e.targetTouches.length,Array.from(e.changedTouches,t=>t.identifier)])); 'ready'").unwrap();
    let points = [
        crate::runtime::RendererTouchPoint {
            id: 0,
            x: 80.0,
            y: 80.0,
        },
        crate::runtime::RendererTouchPoint {
            id: 11,
            x: 260.0,
            y: 80.0,
        },
    ];
    vm.dispatch_touch_contact_updates(&points, "touchstart")
        .unwrap();
    vm.dispatch_touch_contact_updates(&[], "touchcancel")
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(__cancelledTouches)").unwrap(),
        "[[\"first\",0,0,[0,11]],[\"second\",0,0,[0,11]]]"
    );
    vm.dispatch_touch_contact_updates(&points[..1], "touchstart")
        .unwrap();
    vm.dispatch_touch_contact_updates(&[], "touchend").unwrap();
    assert!(vm.active_touch_points.is_empty());
}
