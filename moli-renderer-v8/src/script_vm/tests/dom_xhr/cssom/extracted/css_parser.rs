use super::*;

#[test]
fn css_parser_values_reify_css_tokens_and_protect_nested_sequences() {
    let mut vm = new_parsed_test_vm(
        "https://css-parser.test/",
        "<!doctype html><iframe></iframe>",
    );
    assert_eq!(vm.eval(include_str!("css_parser_values.js")).unwrap(), "ok");
}

#[test]
fn css_parser_rules_consume_declarations_and_nested_rule_lists() {
    let mut vm = new_parsed_test_vm(
        "https://css-parser.test/",
        "<!doctype html><iframe></iframe>",
    );
    vm.eval(include_str!("css_parser_rules.js")).unwrap();
    assert_eq!(vm.eval("globalThis.parserResult").unwrap(), "ok");
}
