use super::*;

#[test]
fn reflected_html_attributes_ignore_foreign_namespaces() {
    let mut vm = new_storage_page_task_executor_test_vm("https://reflection-namespace.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let result = vm.eval(include_str!("reflection_namespace.js")).unwrap();
    let report: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(report["errors"], serde_json::json!([]), "{report}");
    assert_eq!(report["failures"], serde_json::json!([]), "{report}");
    assert_eq!(report["total"], 6210);
}
