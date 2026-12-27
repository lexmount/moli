use super::*;

#[test]
fn marker_orient_reflects_native_angles_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-marker-orient.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_marker_orient.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.checks.length").unwrap(), "364");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
}
