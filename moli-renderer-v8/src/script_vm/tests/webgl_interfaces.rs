use super::*;

#[test]
fn webgl_interfaces_preserve_native_inheritance_values_and_event_state() {
    for url in [
        "https://webgl-interfaces.test/",
        "http://webgl-interfaces.test/",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
            .unwrap();
        vm.eval(&format!(
            "({}).then(value => globalThis.__webGlInterfacesDone = value, error => globalThis.__webGlInterfacesDone = String(error));",
            include_str!("webgl_interfaces.js")
        )).unwrap();
        assert_eq!(
            vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__webGlInterfacesDone").unwrap(), "true", "{url}");
    }
}

#[test]
fn webgl_loss_methods_follow_the_extension_receiver_across_windows() {
    let mut vm = new_storage_page_task_executor_test_vm("https://webgl-loss-receiver.test/");
    let result = vm
        .eval(
            r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const first = document.createElement('canvas').getContext('webgl');
        const second = child.document.createElement('canvas').getContext('webgl2');
        const a = first.getExtension('WEBGL_lose_context');
        const b = second.getExtension('WEBGL_lose_context');
        Object.setPrototypeOf(b, null);
        a.loseContext.call(b);
        return [first.isContextLost(), second.isContextLost()].join();
    })()"#,
        )
        .unwrap();
    let native = crate::context_bootstrap::canvas::native_webgl_enabled();
    assert_eq!(result, format!("false,{native}"));
}
