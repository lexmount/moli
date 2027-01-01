use super::*;

#[test]
fn input_value_setters_follow_the_type_specific_value_mode() {
    let mut vm = new_storage_page_task_executor_test_vm("https://input-value-modes.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("input_value_modes.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "402");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
