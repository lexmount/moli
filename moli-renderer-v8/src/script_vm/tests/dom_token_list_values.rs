use super::*;

#[test]
fn token_list_values_track_reflected_ordered_sets_across_documents() {
    let mut vm = new_storage_page_task_executor_test_vm("https://dom-token-list-values.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("dom_token_list_values.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "1968");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
