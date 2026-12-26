use super::*;

#[test]
fn option_and_select_values_use_their_owner_document_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://option-select-values.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("option_select_values.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "186");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
