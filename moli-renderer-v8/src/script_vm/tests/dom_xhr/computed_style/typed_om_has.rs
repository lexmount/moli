use super::*;

#[test]
fn typed_om_has_agrees_with_live_declarations_and_computed_values() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-has.test/",
        "<!doctype html><body><div id=target></div>",
    );
    assert_eq!(vm.eval(include_str!("typed_om_has.js")).unwrap(), "true");
}
