use super::*;

async fn activation_vm(sandboxed_sibling: bool) -> StandaloneScriptVmHarness {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm_with_loader("https://user-activation.test/", &loader);
    vm.eval(
        r#"
        if (!document.documentElement) document.appendChild(document.createElement('html'));
        if (!document.body) document.documentElement.appendChild(document.createElement('body'));
        document.body.style.margin = '0';
        document.body.innerHTML = '<button id=button style="position:absolute;left:0;top:0;width:200px;height:60px">target</button>';
        globalThis.seen = [];
        for (const type of ['mousedown', 'click']) {
            document.addEventListener(type, () => seen.push(navigator.userActivation.isActive + '/' + navigator.userActivation.hasBeenActive), true);
        }
        globalThis.addActivationFrame = (top, sandboxed) => {
            const iframe = document.createElement('iframe');
            iframe.style.cssText = `position:absolute;left:300px;top:${top}px;width:100px;height:60px;border:0`;
            if (sandboxed) iframe.sandbox = 'allow-scripts';
            iframe.srcdoc = '<!doctype html><body style="margin:0">child</body>';
            document.body.appendChild(iframe);
            return iframe;
        };
        globalThis.frame = addActivationFrame(0, false);
        globalThis.activationState = target =>
            target.navigator.userActivation.isActive + '/' + target.navigator.userActivation.hasBeenActive;
        globalThis.state = () => activationState(window);
        globalThis.childState = () => activationState(frame.contentWindow);
        "#,
    )
    .expect("prepare user activation document");
    publish_layout_for_test(&mut vm);
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "User activation frame").await;
    vm.eval(&format!(
        "globalThis.sibling = addActivationFrame(90, {sandboxed_sibling})"
    ))
    .expect("append sibling activation frame");
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "User activation sibling").await;
    publish_layout_for_test(&mut vm);
    vm
}

fn opaque_child_state(vm: &mut ScriptVm) -> String {
    let child = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .find(|realm| realm.origin == "null")
        .expect("sandboxed child default realm");
    vm.eval_in_child_default_context(
        child.context_id,
        "navigator.userActivation.isActive + '/' + navigator.userActivation.hasBeenActive",
    )
    .unwrap()
}

#[tokio::test]
async fn window_open_consumes_transient_activation_throughout_the_frame_tree() {
    let mut vm = activation_vm(true).await;
    vm.eval("globalThis.namedPopup = open('', 'activation-target')")
        .unwrap();

    for (x, y) in [(350.0, 110.0), (100.0, 30.0)] {
        vm.dispatch_mouse_event_at_point(x, y, "mousedown", 0, Some(1), 0.0, 0.0)
            .unwrap();
        vm.dispatch_mouse_event_at_point(x, y, "mouseup", 0, Some(0), 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(opaque_child_state(&mut vm), "true/true");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
    assert_eq!(
        vm.eval(
            "open('', 'activation-target') === namedPopup && navigator.userActivation.isActive"
        )
        .unwrap(),
        "true"
    );
    assert_eq!(vm.eval("open('', '_blank') !== null").unwrap(), "true");
    assert_eq!(vm.eval("state()").unwrap(), "false/true");
    assert_eq!(vm.eval("childState()").unwrap(), "false/true");
    assert_eq!(opaque_child_state(&mut vm), "false/true");
}

#[test]
fn protocol_user_activation_can_be_consumed_inside_the_request() {
    let mut vm = new_storage_test_vm("https://protocol-activation.test/");
    let replies = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 1,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": r#"
                const before = navigator.userActivation.isActive;
                const popup = open();
                [before, popup !== null, navigator.userActivation.isActive,
                    navigator.userActivation.hasBeenActive].join('/')
            "#,
                    "userGesture": true
                }
            })
            .to_string(),
        )
        .unwrap();
    let reply = replies.iter().find(|reply| reply["id"] == 1).unwrap();
    assert_eq!(
        reply["result"]["result"]["value"], "true/true/false/true",
        "{reply}"
    );
    assert_eq!(
        vm.eval("navigator.userActivation.isActive + '/' + navigator.userActivation.hasBeenActive")
            .unwrap(),
        "false/true"
    );
}

#[tokio::test]
async fn inspector_gestures_persist_on_the_target_window_and_its_ancestors() {
    let mut vm = activation_vm(true).await;
    let child = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .find(|realm| realm.origin == "null")
        .unwrap();
    vm.evaluate_expression_payload_in_context_with_await(
        Some(child.context_id),
        "void 0",
        false,
        true,
        None,
    )
    .unwrap();
    assert_eq!(opaque_child_state(&mut vm), "true/true");
    assert_eq!(vm.eval("state()").unwrap(), "true/true");
    assert_eq!(vm.eval("childState()").unwrap(), "false/false");
    assert_eq!(vm.eval("open(); state()").unwrap(), "false/true");
    assert_eq!(opaque_child_state(&mut vm), "false/true");
    assert_eq!(vm.eval("childState()").unwrap(), "false/false");
}

#[tokio::test]
async fn copy_pointer_lock_and_vibration_use_the_receivers_window_activation() {
    let mut vm = activation_vm(false).await;
    vm.eval("frame.contentDocument.body.tabIndex = 0; frame.contentDocument.body.focus()")
        .unwrap();
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 0, false, false)
        .unwrap();
    vm.eval(
        r#"
        globalThis.locks = {};
        globalThis.probe = (name, target) => {
            // Give each document a nonempty selection so only activation varies.
            target.getSelection().selectAllChildren(target.document.body);
            Element.prototype.requestPointerLock.call(target.document.body)
                .catch(error => locks[name] = error.name);
            return [
                Document.prototype.queryCommandEnabled.call(target.document, 'copy'),
                Document.prototype.execCommand.call(target.document, 'copy'),
                Navigator.prototype.vibrate.call(target.navigator, 1)
            ].join('/');
        };
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("probe('active', frame.contentWindow)").unwrap(),
        "true/true/true"
    );
    assert_eq!(
        vm.eval("probe('inactive', sibling.contentWindow)").unwrap(),
        "false/false/false"
    );
    assert_eq!(
        vm.eval("open(); probe('consumed', frame.contentWindow)")
            .unwrap(),
        "false/false/true"
    );

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[locks.active, locks.inactive, locks.consumed].join('/')")
            .unwrap(),
        "NotSupportedError/NotAllowedError/NotAllowedError"
    );
}

#[tokio::test]
async fn clipboard_authorizes_the_receiver_and_keeps_activation_for_other_calls() {
    let mut vm = activation_vm(false).await;
    vm.eval("globalThis.readResult = ''; navigator.clipboard.readText().catch(error => readResult = error.name)")
        .unwrap();
    assert_eq!(vm.eval("readResult").unwrap(), "NotAllowedError");
    vm.eval("frame.contentDocument.body.tabIndex = 0; frame.contentDocument.body.focus()")
        .unwrap();
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 0, false, false)
        .unwrap();
    vm.eval(
        r#"
        globalThis.writeResult = 'pending';
        globalThis.siblingResult = '';
        const data = new Promise(resolve => globalThis.finishClipboardData = resolve);
        frame.contentWindow.navigator.clipboard.write([new ClipboardItem({'text/plain': data})])
            .then(() => writeResult = 'written', error => writeResult = error.name);
        sibling.contentWindow.navigator.clipboard.writeText('outside activation')
            .catch(error => siblingResult = error.name);
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("siblingResult").unwrap(), "NotAllowedError");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
    vm.eval("open(); finishClipboardData('activated write');")
        .unwrap();
    assert_eq!(vm.eval("childState()").unwrap(), "false/true");
    assert_eq!(vm.eval("writeResult").unwrap(), "written");

    grant_test_clipboard_permissions(&mut vm);
    vm.eval("navigator.clipboard.readText().then(text => readResult = text)")
        .unwrap();
    assert_eq!(vm.eval("readResult").unwrap(), "activated write");
}

#[tokio::test]
async fn unsupported_fullscreen_keeps_activation_available_for_payment_show() {
    let mut vm = activation_vm(false).await;
    vm.eval(
        r#"
        globalThis.results = {};
        const request = new PaymentRequest([{supportedMethods: 'https://payments.test/pay'}],
            {id: 'request', total: {label: 'Total', amount: {currency: 'USD', value: '1.00'}}});
        results.id = request.id;
        results.eventTarget = request instanceof EventTarget;
        request.canMakePayment().then(value => results.canMakePayment = value);
        request.show().catch(error => results.noActivation = error.name);
        document.body.requestFullscreen().catch(error => results.fullscreen = [error.name, error.message]);
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(results)").unwrap(),
        r#"{"id":"request","eventTarget":true,"canMakePayment":false,"noActivation":"SecurityError","fullscreen":["TypeError","Fullscreen requires transient user activation."]}"#,
    );
    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    vm.eval("document.body.requestFullscreen().catch(error => results.fullscreen = [error.name, error.message]);")
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([state(), document.fullscreenEnabled, document.fullscreenElement, results.fullscreen])")
            .unwrap(),
        r#"["true/true",false,null,["TypeError","Fullscreen is not supported on this platform."]]"#,
    );
    vm.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
        .unwrap();
    vm.eval("request.show().catch(error => results.hidden = error.name)")
        .unwrap();
    assert_eq!(vm.eval("results.hidden").unwrap(), "AbortError");
    vm.set_document_activity(moli_page_types::DocumentActivity::new(true, true))
        .unwrap();
    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    vm.eval("request.show().catch(error => results.withActivation = error.name)")
        .unwrap();
    assert_eq!(
        vm.eval("results.withActivation").unwrap(),
        "NotSupportedError"
    );
    assert_eq!(vm.eval("state()").unwrap(), "false/true");
    assert_eq!(vm.eval("childState()").unwrap(), "false/true");
    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .unwrap();
    vm.eval("request.show().catch(error => results.closed = error.name)")
        .unwrap();
    assert_eq!(vm.eval("results.closed").unwrap(), "InvalidStateError");
}

#[tokio::test(flavor = "current_thread")]
async fn trusted_mouse_input_activates_the_target_and_same_origin_descendants() {
    let mut vm = activation_vm(true).await;
    assert_eq!(vm.eval("state()").unwrap(), "false/false");
    assert_eq!(vm.eval("childState()").unwrap(), "false/false");
    assert_eq!(opaque_child_state(&mut vm), "false/false");

    // A script-generated click is not an activation notifying input.
    vm.eval("document.getElementById('button').click()")
        .unwrap();
    assert_eq!(vm.eval("seen.join('|')").unwrap(), "false/false");
    assert_eq!(vm.eval("state()").unwrap(), "false/false");

    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("trusted mouse press");
    assert_eq!(vm.eval("seen.join('|')").unwrap(), "false/false|true/true");
    assert_eq!(vm.eval("state()").unwrap(), "true/true");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
    assert_eq!(opaque_child_state(&mut vm), "false/false");
    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("trusted mouse release");
    assert_eq!(
        vm.eval("seen.join('|')").unwrap(),
        "false/false|true/true|true/true"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn trusted_mouse_and_touch_input_activate_cross_origin_ancestors() {
    for touch in [false, true] {
        let mut vm = activation_vm(true).await;
        if touch {
            vm.dispatch_touch_event_at_point(350.0, 110.0, "touchstart", false)
                .expect("trusted touch start in the sandboxed frame");
            assert_eq!(opaque_child_state(&mut vm), "false/false");
            vm.dispatch_touch_event_at_point(350.0, 110.0, "touchend", false)
                .expect("trusted touch end in the sandboxed frame");
        } else {
            vm.dispatch_mouse_event_at_point(350.0, 110.0, "mousedown", 0, Some(1), 0.0, 0.0)
                .expect("trusted mouse press in the sandboxed frame");
        }
        assert_eq!(opaque_child_state(&mut vm), "true/true");
        assert_eq!(vm.eval("state()").unwrap(), "true/true");
        assert_eq!(vm.eval("childState()").unwrap(), "false/false");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn trusted_key_input_activates_the_focused_frame_and_its_ancestors() {
    let mut vm = activation_vm(false).await;
    vm.eval(
        r#"
        const target = frame.contentDocument.body;
        target.tabIndex = -1;
        target.focus();
        target.addEventListener('keydown', () => globalThis.keyActivation = childState());
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Escape", "Escape", "", 0, false, false)
        .expect("trusted Escape input");
    assert_eq!(vm.eval("keyActivation").unwrap(), "false/false");
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 0, false, false)
        .expect("trusted key input");
    assert_eq!(vm.eval("keyActivation").unwrap(), "true/true");
    assert_eq!(vm.eval("state()").unwrap(), "true/true");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
    assert_eq!(
        vm.eval("activationState(sibling.contentWindow)").unwrap(),
        "false/false"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn retained_user_activation_reads_its_original_iframe_window() {
    for read_before_navigation in [true, false] {
        let mut vm = activation_vm(false).await;
        vm.eval("globalThis.savedNavigator = frame.contentWindow.navigator")
            .unwrap();
        if read_before_navigation {
            vm.eval("globalThis.savedActivation = savedNavigator.userActivation")
                .unwrap();
        }
        vm.eval(
            r#"frame.srcdoc = '<!doctype html><title>replacement</title><body>replacement</body>'"#,
        )
        .unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "Replacement iframe").await;
        publish_layout_for_test(&mut vm);
        assert_eq!(
            vm.eval("frame.contentDocument.title").unwrap(),
            "replacement"
        );
        assert_eq!(
            vm.eval("savedNavigator === frame.contentWindow.navigator")
                .unwrap(),
            "false"
        );
        assert_eq!(vm.eval("childState()").unwrap(), "false/false");

        vm.dispatch_mouse_event_at_point(350.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
            .expect("trusted mouse press in the replacement iframe");
        assert_eq!(vm.eval("childState()").unwrap(), "true/true");
        assert_eq!(
            vm.eval(
                "(() => {
                    const activation = globalThis.savedActivation ?? savedNavigator.userActivation;
                    return activation.isActive + '/' + activation.hasBeenActive;
                })()",
            )
            .unwrap(),
            "false/false",
            "userActivation read before navigation: {read_before_navigation}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn modifier_keydown_leaves_activation_off_until_a_character_key() {
    let mut vm = activation_vm(false).await;
    vm.eval(
        "addEventListener('keydown', event => {
            globalThis.lastKey = event.key + '/' + event.shiftKey + '/' + state();
        })",
    )
    .unwrap();
    for (key, code, modifiers) in [
        ("Alt", "AltLeft", 1),
        ("Control", "ControlLeft", 2),
        ("Meta", "MetaLeft", 4),
        ("Shift", "ShiftLeft", 8),
        ("CapsLock", "CapsLock", 0),
    ] {
        vm.dispatch_key_event("keydown", key, code, "", modifiers, false, false)
            .expect("trusted modifier keydown");
        assert_eq!(
            vm.eval("lastKey").unwrap(),
            format!("{key}/{}/false/false", key == "Shift")
        );
    }
    vm.dispatch_key_event("keydown", "A", "KeyA", "", 8, false, false)
        .expect("trusted Shift+A input");
    assert_eq!(vm.eval("lastKey").unwrap(), "A/true/true/true");
}
