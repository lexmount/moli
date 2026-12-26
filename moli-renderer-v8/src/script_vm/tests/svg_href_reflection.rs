use super::*;

#[test]
fn svg_animated_href_tracks_namespace_changes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-href-reflection.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_href_reflection.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "1122");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
