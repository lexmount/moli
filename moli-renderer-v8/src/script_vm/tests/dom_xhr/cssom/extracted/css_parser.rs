use super::*;

#[test]
fn css_parser_values_reify_css_tokens_and_protect_nested_sequences() {
    let mut vm = new_parsed_test_vm(
        "https://css-parser.test/",
        "<!doctype html><iframe></iframe>",
    );
    assert_eq!(vm.eval(include_str!("css_parser_values.js")).unwrap(), "ok");
}
