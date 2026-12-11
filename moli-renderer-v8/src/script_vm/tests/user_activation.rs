use super::*;

#[cfg(feature = "devtools")]
async fn activation_vm() -> StandaloneScriptVmHarness {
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
        globalThis.frame = document.createElement('iframe');
        frame.style.cssText = 'position:absolute;left:300px;top:0;width:100px;height:60px;border:0';
        frame.srcdoc = '<!doctype html><body style="margin:0">child</body>';
        document.body.appendChild(frame);
        globalThis.state = () => navigator.userActivation.isActive + '/' + navigator.userActivation.hasBeenActive;
        globalThis.childState = () => frame.contentWindow.navigator.userActivation.isActive + '/' + frame.contentWindow.navigator.userActivation.hasBeenActive;
        "#,
    )
    .expect("prepare user activation document");
    publish_layout_for_test(&mut vm);
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "User activation frame").await;
    publish_layout_for_test(&mut vm);
    vm
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn trusted_mouse_input_activates_the_target_window_and_its_descendants() {
    let mut vm = activation_vm().await;
    assert_eq!(vm.eval("state()").unwrap(), "false/false");
    assert_eq!(vm.eval("childState()").unwrap(), "false/false");

    // A script-generated click is not an activation notifying input.
    vm.eval("document.getElementById('button').click()")
        .unwrap();
    assert_eq!(vm.eval("seen.join('|')").unwrap(), "false/false");
    assert_eq!(vm.eval("state()").unwrap(), "false/false");

    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("trusted mouse press");
    assert_eq!(vm.eval("seen.join('|')").unwrap(), "false/false|true/true");
    assert_eq!(vm.eval("state()").unwrap(), "true/true");
    assert_eq!(
        vm.eval("childState()").unwrap(),
        "true/true",
        "the targeted Window activates its descendants"
    );
    vm.dispatch_mouse_event_at_point(100.0, 30.0, "mouseup", 0, Some(0), 0.0, 0.0)
        .expect("trusted mouse release");
    assert_eq!(
        vm.eval("seen.join('|')").unwrap(),
        "false/false|true/true|true/true"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn trusted_mouse_input_in_a_frame_does_not_activate_its_ancestors() {
    let mut vm = activation_vm().await;
    vm.dispatch_mouse_event_at_point(350.0, 30.0, "mousedown", 0, Some(1), 0.0, 0.0)
        .expect("trusted mouse press in the frame");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
    assert_eq!(vm.eval("state()").unwrap(), "false/false");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn trusted_key_input_activates_every_window_in_the_frame_tree() {
    let mut vm = activation_vm().await;
    let realms = vm.live_child_default_runtime_realm_inventory();
    assert_eq!(realms.len(), 1);
    vm.exec_in_execution_context(
        realms[0].context_id,
        "document.body.tabIndex = -1; document.body.focus()",
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 0, false, false)
        .expect("trusted key input");
    assert_eq!(vm.eval("state()").unwrap(), "true/true");
    assert_eq!(vm.eval("childState()").unwrap(), "true/true");
}
