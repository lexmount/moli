use super::*;

#[test]
fn convolvers_use_native_impulse_responses_and_webidl_bindings() {
    let mut vm = new_storage_page_task_executor_test_vm("https://convolvers.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__convolverDone = value, error => globalThis.__convolverDone = String(error));", include_str!("convolver_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__convolverDone").unwrap(), "true");
}

#[test]
fn convolver_renders_acquired_impulses_and_keeps_history_across_pauses() {
    let mut vm = new_storage_page_task_executor_test_vm("https://convolver-processing.test/");
    vm.eval(&format!("({}).then(value => globalThis.__convolverProcessingDone = value, error => globalThis.__convolverProcessingDone = String(error));", include_str!("convolver_processing.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__convolverProcessingDone").unwrap(), "true");
}
