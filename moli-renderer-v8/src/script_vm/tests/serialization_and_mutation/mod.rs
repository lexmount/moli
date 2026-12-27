use super::*;

fn check_serialization_and_mutation(source: &str, expected: usize) {
    let mut vm = new_storage_page_task_executor_test_vm("https://dom-cases.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(source).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 10))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__uiEventResults.total").unwrap(),
        expected.to_string()
    );
}

#[test]
fn svg_filter_enumerations() {
    check_serialization_and_mutation(include_str!("svg_filter_enumerations.js"), 5744);
}

#[test]
fn xml_prefix_bindings() {
    check_serialization_and_mutation(include_str!("xml_prefix_bindings.js"), 4614);
}

#[test]
fn xml_namespace_attributes() {
    check_serialization_and_mutation(include_str!("xml_namespace_attributes.js"), 5992);
}

#[test]
fn xml_serializer_nodes() {
    check_serialization_and_mutation(include_str!("xml_serializer_nodes.js"), 1172);
}

#[test]
fn html_serialization() {
    check_serialization_and_mutation(include_str!("html_serialization.js"), 1080);
}

#[test]
fn document_type_copies() {
    check_serialization_and_mutation(include_str!("document_type_copies.js"), 1680);
}

#[test]
fn mutation_snapshots() {
    check_serialization_and_mutation(include_str!("mutation_snapshots.js"), 800);
}
