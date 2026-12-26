use super::*;

fn check_cases(script: &str, expected: usize) {
    let mut vm = new_storage_page_task_executor_test_vm("https://binding-cases.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(script).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(bindingChecks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("bindingChecks.length").unwrap(),
        expected.to_string()
    );
}

#[test]
fn dom_attribute_and_adjacent_methods() {
    check_cases(include_str!("dom_attribute_and_adjacent_methods.js"), 2208);
}

#[test]
fn svg_transform_list_bindings() {
    check_cases(include_str!("svg_transform_list_bindings.js"), 6846);
}

#[test]
fn svg_value_list_bindings() {
    check_cases(include_str!("svg_value_list_bindings.js"), 5598);
}

#[test]
fn svg_href_bindings() {
    check_cases(include_str!("svg_href_bindings.js"), 2310);
}

#[test]
fn dom_token_list_receivers() {
    check_cases(include_str!("dom_token_list_receivers.js"), 144);
}
