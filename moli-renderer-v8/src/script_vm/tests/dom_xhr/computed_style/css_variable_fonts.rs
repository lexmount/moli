use super::*;

#[test]
fn css_variable_fonts_parse_native_declarations_in_live_and_windowless_documents() {
    let mut vm = new_parsed_test_vm("https://variable-fonts.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_variable_font_declarations.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reify_font_style_keywords_without_losing_angles() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-style.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_font_style.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(275));
}

#[test]
fn font_variation_axes_keep_order_and_duplicates_after_invalid_assignments() {
    let mut vm = new_parsed_test_vm(
        "https://font-variation-axes-keep-order.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const doc of [document, document.implementation.createHTMLDocument('')]) {
    const style = doc.createElement('span').style;
    const list = '"wght" 700, "wdth" 90, "wght" 600';
    style.setProperty('font-variation-settings', list, 'important');
    style.fontVariationSettings = '"bad" 400';
    if (style.fontVariationSettings !== list ||
        style.getPropertyPriority('font-variation-settings') !== 'important') return 'invalid';
    style.fontVariationSettings = 'normal';
    if (style.getPropertyValue('font-variation-settings') !== 'normal' ||
        style.getPropertyPriority('font-variation-settings')) return 'replacement';
  }
  return 'ok';
})()
"#,
        )
        .expect("retain duplicate variation axes through failed writes");
    assert_eq!(result, "ok");
}

#[test]
fn css_variable_fonts_resolve_cascade_and_reset_with_font_shorthand() {
    let mut vm = new_parsed_test_vm("https://variable-fonts.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_variable_font_computation.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn font_alternate_values_can_be_copied_between_detached_elements() {
    let mut vm = new_parsed_test_vm("https://typed-om.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const a = document.createElement('span');
  const b = document.createElement('span');
  const property = 'font-variant-alternates';
  a.style.fontVariantAlternates = 'historical-forms';
  const keyword = a.attributeStyleMap.get(property);
  a.style.fontVariantAlternates = 'styleset(alt)';
  const functional = a.attributeStyleMap.get(property);
  b.attributeStyleMap.set(property, functional);
  a.attributeStyleMap.set(property, keyword);
  return [keyword.value, functional.constructor === CSSStyleValue,
    b.style.fontVariantAlternates, a.style.fontVariantAlternates].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "historical-forms|true|styleset(alt)|historical-forms"
    );
}

#[test]
fn computed_font_style_snapshots_keep_oblique_angles_after_keyword_replacement() {
    let mut vm = new_parsed_test_vm("https://typed-om.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.body, property = 'font-style';
  const values = target.computedStyleMap();
  target.style.fontStyle = 'oblique 23deg';
  const angle = values.get(property);
  target.attributeStyleMap.set(property, new CSSKeywordValue('italic'));
  const keyword = values.get(property);
  const log = [angle.constructor === CSSStyleValue, String(angle), keyword.value,
    keyword instanceof CSSKeywordValue];
  target.attributeStyleMap.set(property, angle);
  log.push(getComputedStyle(target).fontStyle);
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|oblique 23deg|italic|true|oblique 23deg");
}
