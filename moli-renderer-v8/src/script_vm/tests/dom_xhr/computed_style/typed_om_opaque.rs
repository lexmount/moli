use super::*;

#[test]
fn typed_om_opaque_values_preserve_snapshots_and_list_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://opaque-values.test/",
        "<!doctype html><body><div id=source></div><div id=target></div>",
    );
    assert_eq!(vm.eval(include_str!("typed_om_opaque.js")).unwrap(), "true");
}
