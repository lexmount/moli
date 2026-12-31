use super::*;

#[test]
fn file_value_interfaces_use_native_receiver_and_promise_error_adapters() {
    let mut vm = new_storage_page_task_executor_test_vm("https://file-value-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("file_value_receivers.js")).unwrap();
    vm.eval_after_selected_page_tasks("0").unwrap();
    assert_eq!(vm.eval("__fileValueResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__fileValueResults.failures)")
            .unwrap(),
        "[]"
    );
}
