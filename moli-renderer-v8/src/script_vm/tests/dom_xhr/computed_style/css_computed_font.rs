use super::*;

#[test]
fn css_style_property_maps_reify_font_alternates_and_preserve_functional_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-alternates.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_font_alternates.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(150));
}

#[test]
fn css_computed_font_serializes_resolved_longhands_and_retains_values() {
    let mut vm = new_parsed_test_vm("https://computed-font.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_computed_font.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_computed_font_size_adjust_uses_native_reset_and_cascade() {
    let mut vm = new_parsed_test_vm("https://font-size-adjust.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_computed_font_size_adjust.js"))
            .unwrap(),
        "true"
    );
}
