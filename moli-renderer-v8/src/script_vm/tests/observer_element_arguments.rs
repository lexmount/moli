use super::*;

#[test]
fn observer_element_arguments_use_native_interface_identity() {
    let mut vm = new_parsed_test_vm(
        "https://observer-element-arguments.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(include_str!(
            "../../../tests/fixtures/observer-element-arguments.js"
        ))
        .unwrap();
    assert_eq!(result, r#"{"total":214,"failures":[]}"#);
}
