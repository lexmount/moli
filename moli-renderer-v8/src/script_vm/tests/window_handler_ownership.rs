use super::*;

#[test]
fn borrowed_window_handlers_use_the_target_window_and_its_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://window-handler-ownership.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("window_handler_ownership.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.rows.length").unwrap(), "212");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.pass).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
