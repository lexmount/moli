use super::*;

#[test]
fn iir_filters_use_native_coefficients_webidl_and_analytic_frequency_responses() {
    let mut vm = new_storage_page_task_executor_test_vm("https://iir-filters.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!("({}).then(value => globalThis.__iirDone = value, error => globalThis.__iirDone = String(error));", include_str!("iir_filter_interfaces.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__iirDone").unwrap(), "true");
}

#[test]
fn iir_filters_render_offline_pcm_and_keep_tail_history() {
    let mut vm = new_storage_page_task_executor_test_vm("https://iir-rendering.test/");
    vm.eval(&format!("({}).then(value => globalThis.__iirRenderDone = value, error => globalThis.__iirRenderDone = String(error));", include_str!("iir_filter_rendering.js"))).unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__iirRenderDone").unwrap(), "true");
}
