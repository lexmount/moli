use super::*;

#[test]
fn svg_text_value_lists_observe_item_ownership_and_mutation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-text-value-lists.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_text_value_lists.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "390");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
