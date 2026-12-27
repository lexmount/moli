use super::*;

#[test]
fn css_style_property_maps_reify_builtin_font_palettes() {
    let mut vm = new_parsed_test_vm(
        "https://css-font-palette.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_font_palette.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(225));
}

#[test]
fn css_style_declarations_commit_before_custom_element_reactions() {
    let mut vm = new_parsed_test_vm("https://css-style-reactions.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(include_str!("css_style_reactions.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reify_single_grid_line_identifiers() {
    let mut vm = new_parsed_test_vm("https://typed-grid-lines.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const keyword = (value, name) => value instanceof CSSKeywordValue && value.value === name;
  const el = document.createElement("div");
  document.body.append(el);
  const inline = el.attributeStyleMap;
  const computed = el.computedStyleMap();
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".test {}");
  const rule = sheet.cssRules[0].styleMap;
  for (const property of ["grid-row-start", "grid-row-end", "grid-column-start", "grid-column-end"]) {
    if (!keyword(computed.get(property), "auto")) return property + " initial";
    for (const [source, name] of [["AUTO", "auto"], ["a\\75 to", "auto"],
                                   ["TrackName", "TrackName"], ["My\\ line", "My line"]]) {
      const parsed = CSSStyleValue.parseAll(property, source);
      if (parsed.length !== 1 || !keyword(parsed[0], name))
        return property + " parse " + source;
      rule.set(property, new CSSKeywordValue(name));
      if (!keyword(rule.get(property), name)) return property + " rule " + source;
      inline.set(property, rule.get(property));
      if (!keyword(inline.get(property), name) || !keyword(computed.get(property), name))
        return property + " read " + source;
    }
    for (const css of ["2", "span 2", "3 TrackName", "span TrackName"]) {
      const value = CSSStyleValue.parse(property, css);
      inline.set(property, value);
      if (value.constructor !== CSSStyleValue || inline.get(property).constructor !== CSSStyleValue ||
          computed.get(property).constructor !== CSSStyleValue)
        return property + " compound " + css;
    }
    const before = el.style.cssText;
    let error;
    try { inline.set(property, new CSSKeywordValue("span")); } catch (e) { error = e; }
    if (!(error instanceof TypeError) || el.style.cssText !== before) return property + " invalid";
    inline.set(property, "var(--line, auto)");
    if (!(inline.get(property) instanceof CSSUnparsedValue) ||
        !keyword(computed.get(property), "auto"))
      return property + " var";
  }
  return "ok";
})()
"#,
        )
        .expect("grid lines should expose auto and standalone names as identifiers");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_defer_percentage_ranges_until_computed_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-percentage-ranges.test/",
        "<!doctype html><body><div id=target></div>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
                const element = document.getElementById('target');
                for (const property of ['width', 'height', 'padding-left']) {
                    const input = CSS.percent(-12.5);
                    element.attributeStyleMap.set(property, input);
                    if (element.style.getPropertyValue(property) !== 'calc(-12.5%)')
                        throw new Error(property + ': range must be deferred in the declaration');
                    if (input.value !== -12.5) throw new Error('input was mutated');
                    const computed = element.computedStyleMap().get(property);
                    if (!(computed instanceof CSSUnitValue) || computed.unit !== 'percent' || computed.value !== 0)
                        throw new Error(property + ': computed percentage was not clamped: ' + computed);
                }
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_use_destination_numeric_grammars() {
    let mut vm = new_parsed_test_vm(
        "https://typed-numeric-grammar.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.createElement("div");
  const sheet = new CSSStyleSheet();
  sheet.replaceSync("div {}");
  const rule = sheet.cssRules[0];
  const length = new CSSMathSum(CSS.px(7), CSS.percent(2));
  const angle = new CSSMathSum(CSS.deg(5), CSS.turn(0.25));
  const count = new CSSMathSum(1, 2);
  const delay = new CSSMathSum(CSS.ms(5), CSS.s(1));
  for (const [map, style] of [[el.attributeStyleMap, el.style], [rule.styleMap, rule.style]]) {
    for (const [value, names] of [
      [length, ["width", "stroke-width", "word-spacing", "background-size", "grid-template-columns"]],
      [count, ["column-count", "line-height"]],
      [angle, ["offset-rotate"]],
      [delay, ["transition-duration"]],
    ]) {
      for (const name of names) {
        map.set(name, value);
        if (!map.get(name).equals(value)) throw new Error(name + " lost its operands");
        const before = style.cssText;
        let error;
        try { map.set(name, value === delay ? length : delay); } catch (e) { error = e; }
        if (!(error instanceof TypeError) || style.cssText !== before) throw new Error(name + " invalid write");
      }
    }
    for (const [name, v] of [
      ["font-weight", 0.99999999], ["font-weight", 1000.00001],
      ["initial-letter", 0.99999999], ["animation-iteration-count", -2.5],
    ]) {
      map.set(name, new CSSMathSum(CSS.number(v)));
      const result = map.get(name);
      if (!(result instanceof CSSMathSum) || result.values[0].value !== v)
        throw new Error(name + " collapsed an out-of-range sum to a literal");
    }
    const exact = 1.23456789123;
    for (const [name, unit] of [
      ["font-weight", CSS.number(500)], ["initial-letter", CSS.number(exact)],
      ["animation-iteration-count", CSS.number(exact)],
      ["-webkit-animation-iteration-count", CSS.number(exact)],
      ["letter-spacing", CSS.px(exact)],
    ]) {
      map.set(name, new CSSMathSum(unit));
      const result = map.get(name);
      if (!(result instanceof CSSUnitValue) || result.unit !== unit.unit || result.value !== unit.value)
        throw new Error(name + " lost the unit or precision of a single-term sum");
    }
    map.set("grid-template-columns", CSS.fr(0));
    const before = style.cssText;
    let error;
    try { map.set("grid-template-columns", CSS.fr(-0)); } catch (e) { error = e; }
    if (!(error instanceof TypeError) || style.cssText !== before) throw new Error("negative zero fraction");
    map.set("transform", new CSSTransformValue([new CSSTranslate(length, CSS.px(0)), new CSSRotate(angle)]));
    const transform = map.get("transform");
    if (!transform[0].x.equals(length) || !transform[1].angle.equals(angle))
      throw new Error("transform lost its operands");
    if (CSS.supports("width", "calc()")) throw new Error("invalid text became valid");
  }
  return "ok";
})()
"#,
        )
        .expect("numeric operands should preserve their structure across writes");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_reject_math_for_opaque_values() {
    let mut vm = new_parsed_test_vm("https://typed-math-writes.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.createElement("div");
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".test {}");
  const rule = sheet.cssRules[0];
  const number = new CSSMathSum(2, 3);
  const length = new CSSMathSum(CSS.px(2), CSS.em(1));
  for (const [map, style] of [[el.attributeStyleMap, el.style], [rule.styleMap, rule.style]]) {
    style.cssText = "color: red";
    for (const [property, input] of [
      ["grid-row-start", number], ["grid-row-end", number],
      ["grid-column-start", number], ["grid-column-end", number],
      ["aspect-ratio", number], ["object-position", length],
    ]) {
      map.set(property, String(input));
      const opaque = map.get(property);
      if (opaque.constructor !== CSSStyleValue)
        return "expected opaque " + property;
      map.set(property, opaque);
      style.setProperty(property, "inherit", "important");
      const before = style.cssText;
      let error;
      try { map.set(property, input); } catch (e) { error = e; }
      if (!(error instanceof TypeError) || style.cssText !== before)
        return JSON.stringify([property, "invalid write", before, style.cssText]);
    }
    map.set("width", length);
    map.set("column-count", number);
    if (!map.get("width").equals(length) || !map.get("column-count").equals(number))
      return "numeric expression changed";
  }
  return "ok";
})()
"#,
        )
        .expect("typed writes should require a numeric value for the whole property");
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_share_declarations_and_validate_native_types() {
    let mut vm = new_parsed_test_vm(
        "https://css-style-map.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_style_property_map.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reify_text_size_adjust_percentages() {
    let mut vm = new_parsed_test_vm(
        "https://css-text-size-adjust.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_text_size_adjust.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(325));
}

#[test]
fn css_style_property_map_uses_the_backup_reaction_queue() {
    let mut vm = new_parsed_test_vm("https://css-typed-reactions.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(
            r#"(() => {
        globalThis.observedWidths = [];
        customElements.define('style-map-reactions', class extends HTMLElement {
            static get observedAttributes() { return ['style']; }
            attributeChangedCallback() {
                observedWidths.push(this.attributeStyleMap.get('width').value);
                if (observedWidths.length === 1) this.style.width = '75px';
            }
        });
        const el = document.createElement('style-map-reactions');
        const map = el.attributeStyleMap;
        map.delete('height');
        map.clear();
        map.set('width', CSS.px(25));
        return el.style.width === '25px' && !observedWidths.length;
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(vm.eval("observedWidths.join(',')").unwrap(), "25,75");
}

#[test]
fn css_style_property_maps_reify_numeric_column_count_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-column-count.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_column_count.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(325));
}

#[test]
fn css_style_property_maps_retain_precise_unit_inputs_until_replacement() {
    let mut vm = new_parsed_test_vm(
        "https://declared-units.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_declared_units.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reify_scoped_names_without_splitting_lists() {
    let mut vm = new_parsed_test_vm(
        "https://css-scoped-names.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_scoped_names.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(600));
}

#[test]
fn typed_default_keywords_and_compound_values_retain_their_category() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-default-keywords.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_default_keywords.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]));
    assert_eq!(result["checks"], 3788);
}

#[test]
fn step_easings_distinguish_specified_keywords_from_computed_functions() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-easings.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm.eval(include_str!("css_typed_easings.js")).unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]));
    assert_eq!(result["checks"], 1047);
}

#[test]
fn css_style_property_maps_reject_numeric_shorthand_writes_atomically() {
    let mut vm = new_parsed_test_vm(
        "https://css-typed-shorthand-writes.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_shorthand_writes.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]));
    assert_eq!(result["checks"], 689);
}

#[test]
fn css_style_property_maps_distinguish_specified_and_computed_grammars() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm.eval(r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const inline = el.attributeStyleMap;
  const computed = el.computedStyleMap();
  el.style.cssText = "color: rgb(1 2 3); border-top-color: currentColor; column-rule: 2px solid green; transition-property: width";
  if (inline.get("border-top-color").value !== "currentcolor") return "specified color";
  const color = computed.get("border-top-color");
  if (String(color) !== "rgb(1, 2, 3)" || color instanceof CSSKeywordValue) return "computed color";
  el.style.color = "blue";
  inline.set("border-top-color", color);
  if (el.style.borderTopColor !== "rgb(1, 2, 3)") return "color writeback";
  if (inline.get("transition-property") instanceof CSSKeywordValue ||
      computed.get("transition-property").value !== "width") return "transition property";
  if (inline.get("column-rule-width").value !== 2 ||
      computed.get("column-rule-width") instanceof CSSUnitValue) return "column rule";
  inline.set("shape-image-threshold", CSS.number(0.25));
  try {
    inline.set("shape-image-threshold", CSS.percent(50));
    return "typed percentage accepted";
  } catch (e) {
    if (!(e instanceof TypeError)) throw e;
  }
  return inline.get("shape-image-threshold").value === 0.25;
})()
"#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_share_keyword_validation_with_css_text() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const map = el.attributeStyleMap;
  for (const [name, value] of [
    ["writing-mode", "sideways-lr"], ["break-after", "recto"],
    ["font-variant-caps", "all-small-caps"], ["touch-action", "pan-down"],
    ["pointer-events", "bounding-box"], ["display", "math"]
  ]) {
    map.set(name, new CSSKeywordValue(value));
    if (map.get(name).value !== value) return name;
  }
  el.style.removeProperty("writing-mode");
  if (getComputedStyle(el).display !== "inline") return "HTML math fallback";
  el.style.touchAction = "pan-right pan-left";
  return map.get("touch-action").value === "pan-down";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_inherit_speak_across_style_changes() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("span"));
  const map = el.computedStyleMap();
  document.body.attributeStyleMap.set("speak", new CSSKeywordValue("never"));
  if (map.get("speak").value !== "never") return "inherit";
  el.style.speak = "always";
  if (map.get("speak").value !== "always") return "override";
  el.attributeStyleMap.delete("speak");
  return map.get("speak").value === "never";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_resolve_column_height_and_reset_the_shorthand() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const map = el.attributeStyleMap;
  el.style.fontSize = "12px";
  map.set("column-height", CSS.em(2));
  if (map.get("column-height").unit !== "em" ||
      String(el.computedStyleMap().get("column-height")) !== "24px") return "height";
  el.style.columns = "2 / 10px";
  if (map.get("column-height").value !== 10) return "shorthand";
  map.set("column-wrap", new CSSKeywordValue("wrap"));
  el.style.columns = "3";
  return map.get("column-height").value === "auto" && map.get("column-wrap").value === "auto";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_invalidate_border_image_repeat_keyword_writes() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const map = el.attributeStyleMap;
  const name = "border-image-repeat";
  map.set(name, new CSSKeywordValue("round"));
  if (map.get(name).value !== "round") return "keyword";
  if (el.computedStyleMap().get(name) instanceof CSSKeywordValue) return "computed";
  el.style.borderImageRepeat = "round";
  if (map.get(name) instanceof CSSKeywordValue || String(map.get(name)) !== "round") return "CSSOM";
  map.set(name, "round space");
  return String(map.get(name)) === "round space";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_track_vertical_align_longhand_changes() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const map = el.attributeStyleMap;
  const name = "vertical-align";
  const n = 1.00000000001;
  map.set(name, CSS.px(n));
  if (map.get(name).value !== n) return "specified precision";
  map.set(name, CSS.percent(25));
  if (el.computedStyleMap().get(name).unit !== "percent") return "computed percentage";
  el.style.baselineShift = "super";
  if (map.get(name).value !== "super") return "longhand mutation";
  map.set(name, "middle 3px");
  return String(map.get(name)) === "middle 3px" && !(map.get(name) instanceof CSSUnitValue);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_preserve_repeated_grid_tracks_on_writeback() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.createElement("div").attributeStyleMap;
  const target = document.createElement("div").attributeStyleMap;
  for (const value of ["repeat(3, 80px) / auto-flow", "auto-flow dense / repeat(auto-fit, 20px)"]) {
    source.set("grid", value);
    if (!source.has("grid")) return value;
    target.set("grid", source.get("grid"));
    if (String(target.get("grid")) !== value) return value;
  }
  target.set("grid-template-rows", "1px");
  return !target.has("grid");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_retain_filter_urls_in_mixed_lists() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.createElement("div");
  for (const name of ["filter", "backdrop-filter"]) {
    const value = CSSStyleValue.parse(name, "url(filters.svg#fx) blur(2px)");
    el.attributeStyleMap.set(name, value);
    const stored = String(el.attributeStyleMap.get(name));
    if (!stored.includes("filters.svg#fx") || !stored.endsWith(" blur(2px)")) return name;
    if (CSS.supports(name, "url(a), blur(2px)")) return "comma";
  }
  return true;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn css_style_property_maps_keep_composite_text_indent_opaque() {
    let mut vm = new_parsed_test_vm("https://style-map.test/", "<!doctype html><body>");
    let result = vm.eval(r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const dest = document.createElement("div");
  const map = el.attributeStyleMap;
  el.style.textIndent = "each-line 5em hanging";
  const value = map.get("text-indent");
  if (value.constructor !== CSSStyleValue || String(value) !== "5em hanging each-line") return "specified";
  dest.attributeStyleMap.set("text-indent", value);
  if (dest.style.textIndent !== el.style.textIndent) return "writeback";
  if (el.computedStyleMap().get("text-indent").constructor !== CSSStyleValue) return "computed";
  map.set("text-indent", CSS.px(5));
  return map.get("text-indent").value === 5;
})()
"#).unwrap();
    assert_eq!(result, "true");
}
