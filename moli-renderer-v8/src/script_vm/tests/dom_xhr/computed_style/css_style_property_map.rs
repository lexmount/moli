use super::*;

#[test]
fn logical_border_pairs_follow_the_computed_writing_mode() {
    let mut vm = new_parsed_test_vm(
        "https://logical-borders.test/",
        "<!doctype html><style>div { writing-mode: vertical-rl; direction: rtl }</style><div></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const box = document.querySelector('div');
                const map = box.attributeStyleMap;
                const computed = box.computedStyleMap();
                const rule = document.styleSheets[0].cssRules[0].styleMap;
                for (const [axis, end] of [['block', 'left'], ['inline', 'top']]) {
                    const width = 'border-' + axis + '-width';
                    const style = 'border-' + axis + '-style';
                    rule.set(style, new CSSKeywordValue('solid'));
                    if (computed.get(style).value !== 'solid') return style;
                    map.set(width, new CSSKeywordValue('thin'));
                    if (map.get(width).value !== 'thin' || computed.get(width).unit !== 'px' ||
                        computed.get(width).value !== 1) return 'keyword ' + width;
                    map.set(width, CSS.px(2));
                    try {
                        map.set(width, CSS.percent(5));
                        return 'accepted percentage ' + width;
                    } catch (error) {
                        if (!(error instanceof TypeError)) throw error;
                    }
                    if (computed.get(width).value !== 2) return 'invalid write ' + width;
                    map.set('border-' + end + '-width', CSS.px(4));
                    const sides = computed.getAll(width);
                    if (sides.length !== 1 || sides[0].constructor !== CSSStyleValue ||
                        String(sides[0]) !== '2px 4px') return 'mapped sides ' + width + ' ' + sides;
                    const pair = CSSStyleValue.parse(style, 'solid dotted');
                    map.set(style, pair);
                    if (map.get(style).constructor !== CSSStyleValue ||
                        String(computed.get(style)) !== 'solid dotted') return 'style pair ' + style;
                }
                return 'ok';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn scroll_snap_align_computed_values_retain_both_axes() {
    let mut vm = new_parsed_test_vm(
        "https://scroll-snap-align.test/",
        "<!doctype html><style>div { scroll-snap-align: center }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'scroll-snap-align';
                const [first, second] = document.querySelectorAll('div');
                const declared = first.attributeStyleMap;
                const computed = first.computedStyleMap();
                const pair = (value, text) => value.constructor === CSSStyleValue && String(value) === text;
                const original = computed.get(property);
                if (!pair(original, 'center')) return 'rule';
                declared.set(property, new CSSKeywordValue('start'));
                if (!(declared.get(property) instanceof CSSKeywordValue)) return 'specified';
                if (!pair(computed.get(property), 'start')) return 'single keyword';
                const values = computed.getAll(property);
                if (values.length !== 1 || !pair(values[0], 'start')) return 'getAll';
                if (!pair(new Map(computed).get(property)[0], 'start')) return 'iteration';
                first.style.scrollSnapAlign = 'end start';
                if (!pair(computed.get(property), 'end start')) return 'distinct axes';
                if (!pair(original, 'center')) return 'retained value';
                second.attributeStyleMap.set(property, values[0]);
                return getComputedStyle(second).scrollSnapAlign;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "start");
}

#[test]
fn paint_order_style_maps_retain_explicit_components() {
    let mut vm = new_parsed_test_vm(
        "https://css-paint-order.test/",
        "<!doctype html><style>div { paint-order: fill stroke }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            JSON.stringify((() => {
                const property = 'paint-order';
                const [first, second] = document.querySelectorAll('div');
                const rule = document.styleSheets[0].cssRules[0];
                const opaque = value => value.constructor === CSSStyleValue && String(value) === 'fill';
                const keyword = value => value instanceof CSSKeywordValue && value.value === 'fill';
                const ruleValue = rule.styleMap.get(property);
                const fromRule = opaque(ruleValue) && opaque(first.computedStyleMap().get(property));

                first.attributeStyleMap.set(property, new CSSKeywordValue('fill'));
                const scalar = keyword(first.attributeStyleMap.get(property)) &&
                    keyword(first.computedStyleMap().get(property));
                first.attributeStyleMap.set(property, ruleValue);
                const list = first.attributeStyleMap.get(property);
                const compound = opaque(list) && opaque(first.computedStyleMap().get(property));

                second.attributeStyleMap.set(property, list);
                const copied = opaque(second.attributeStyleMap.get(property));
                const serialized = rule.style.getPropertyValue(property) === 'fill' &&
                    first.style.getPropertyValue(property) === 'fill' &&
                    getComputedStyle(first).getPropertyValue(property) === 'fill';
                first.style.setProperty(property, 'fill');
                const restored = keyword(first.attributeStyleMap.get(property)) &&
                    keyword(first.computedStyleMap().get(property));
                return {fromRule, scalar, compound, copied, serialized, restored};
            })());
            "#,
        )
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "fromRule": true, "scalar": true, "compound": true,
            "copied": true, "serialized": true, "restored": true,
        })
    );
}

#[test]
fn typed_list_write_keeps_all_previous_entries_after_an_invalid_tail() {
    let mut vm = new_parsed_test_vm("https://typed-om.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const style = document.body.attributeStyleMap;
  const property = 'transition-duration';
  style.set(property, CSS.s(1), CSS.s(2));
  const previous = style.getAll(property);
  let error;
  try { style.set(property, CSS.s(3), CSS.px(2)); } catch (e) { error = e.name; }
  return [error, previous.join(','), style.getAll(property).join(',')].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "TypeError|1s,2s|1s,2s");
}

#[test]
fn typed_corner_radius_rejects_time_without_mutating_the_declared_length() {
    let mut vm = new_parsed_test_vm("https://typed-om.test/", "<!doctype html><body><div></div>");
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.querySelector('div');
  const map = element.attributeStyleMap;
  const name = 'border-top-left-radius';
  map.set(name, CSS.px(7));
  const old = map.get(name);
  let error = '';
  try { map.set(name, CSS.s(2)); } catch (e) { error = e.name; }
  return [error, old, map.get(name), getComputedStyle(element).borderTopLeftRadius].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "TypeError|7px|7px|7px");
}

#[test]
fn image_rendering_keywords_survive_typed_om_and_inheritance() {
    let mut vm = new_parsed_test_vm(
        "https://image-rendering.test/",
        "<!doctype html><div><img></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'image-rendering';
                const parent = document.querySelector('div');
                const image = document.querySelector('img');
                const declared = parent.attributeStyleMap;
                const inherited = image.computedStyleMap();
                for (const keyword of ['smooth', 'high-quality']) {
                    if (!CSS.supports(property, keyword)) return 'unsupported ' + keyword;
                    declared.set(property, new CSSKeywordValue(keyword));
                    for (const value of [CSSStyleValue.parse(property, keyword),
                                         declared.get(property), inherited.get(property)]) {
                        if (!(value instanceof CSSKeywordValue) || value.value !== keyword)
                            return 'keyword ' + keyword;
                    }
                    parent.style.imageRendering = keyword + ' crisp-edges';
                    if (parent.style.imageRendering !== keyword ||
                        getComputedStyle(image).imageRendering !== keyword)
                        return 'serialization ' + keyword;
                }
                return 'ok';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_vertical_align_preserves_zero_and_compound_values() {
    let mut vm = new_parsed_test_vm(
        "https://css-vertical-align.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let result = vm
        .eval(include_str!("css_typed_vertical_align.js"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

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
fn css_style_property_maps_preserve_typed_column_rules_until_css_replaces_them() {
    let mut vm = new_parsed_test_vm(
        "https://css-column-rules.test/",
        "<!doctype html><style>.test {}</style><div></div>",
    );
    assert_eq!(vm.eval(include_str!("css_column_rules.js")).unwrap(), "ok");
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
    // Declared sums preserve angle units and normalize time operands to seconds.
    for (const [value, names, expected = value] of [
      [length, ["width", "stroke-width", "word-spacing", "background-size", "grid-template-columns"]],
      [count, ["column-count", "line-height"]],
      [angle, ["offset-rotate"]],
      [delay, ["transition-duration"], new CSSMathSum(CSS.s(0.005), CSS.s(1))],
      [new CSSMathSum(CSS.s(0), CSS.ms(0)), ["transition-duration"], new CSSMathSum(CSS.s(0), CSS.s(0))],
    ]) {
      for (const name of names) {
        map.set(name, value);
        if (!map.get(name).equals(expected)) throw new Error(name + " lost its operands");
        const before = style.cssText;
        let error;
        try { map.set(name, name === "transition-duration" ? length : delay); } catch (e) { error = e; }
        if (!(error instanceof TypeError) || style.cssText !== before) throw new Error(name + " invalid write");
      }
    }
    if (!angle.equals(new CSSMathSum(CSS.deg(5), CSS.turn(0.25))) ||
        !delay.equals(new CSSMathSum(CSS.ms(5), CSS.s(1))))
      throw new Error("a write changed the input expression");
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
    for (const n of [0, -0, 0]) {
      map.set("grid-template-columns", CSS.fr(n));
      if (!Object.is(map.get("grid-template-columns").value, n)) throw new Error("signed zero fraction");
    }
    const before = style.cssText;
    for (const fraction of [CSS.fr(-1e-40), CSS.fr(-Number.MIN_VALUE), "-1e-46fr"]) {
      let error;
      try { map.set("grid-template-columns", fraction); } catch (e) { error = e; }
      if (!(error instanceof TypeError) || style.cssText !== before) throw new Error("negative fraction");
    }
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
    assert_eq!(result["checks"], 4206);
    assert_eq!(result["cases"].as_array().map(Vec::len), Some(750));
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
    assert_eq!(result["checks"], 1385);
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
    assert_eq!(result["checks"], 725);
}

#[test]
fn font_variant_caps_round_trips_through_typed_and_computed_styles() {
    let mut vm = new_parsed_test_vm(
        "https://font-variant-caps.test/",
        "<!doctype html><div><span></span></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const element = document.querySelector('div');
                const property = 'font-variant-caps';
                for (const value of ['normal', 'small-caps', 'all-small-caps', 'petite-caps',
                                     'all-petite-caps', 'unicase', 'titling-caps']) {
                    element.attributeStyleMap.set(property, new CSSKeywordValue(value));
                    for (const map of [element.attributeStyleMap, element.computedStyleMap()]) {
                        const keyword = map.get(property);
                        if (!(keyword instanceof CSSKeywordValue) || keyword.value !== value)
                            return 'typed value: ' + value;
                    }
                    if (getComputedStyle(element.firstElementChild).fontVariantCaps !== value)
                        return 'inherited value: ' + value;
                    element.style.cssText = '';
                    element.style.fontVariant = value;
                    if (element.style.fontVariantCaps !== value) return 'font-variant: ' + value;
                    const validInFont = value === 'normal' || value === 'small-caps';
                    if (CSS.supports('font', value + ' 16px serif') !== validInFont)
                        return 'font: ' + value;
                }
                element.style.fontVariantCaps = 'normal unicase';
                return element.style.fontVariantCaps;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "titling-caps");
}

#[test]
fn text_indent_preserves_keywords_when_copying_typed_values() {
    let mut vm = new_parsed_test_vm(
        "https://text-indent.test/",
        "<!doctype html><div></div><div style='font-size: 20px'></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const [source, target] = document.querySelectorAll('div');
                const prop = 'text-indent';
                for (const [input, specified, computed] of [
                    ['each-line 2em', '2em each-line', '40px each-line'],
                    ['hanging -15%', '-15% hanging', '-15% hanging'],
                    ['each-line 1em HANGING', '1em hanging each-line', '20px hanging each-line'],
                ]) {
                    source.style.textIndent = input;
                    const value = source.attributeStyleMap.get(prop);
                    if (value?.constructor !== CSSStyleValue || String(value) !== specified)
                        return input + ' read as ' + value;
                    target.attributeStyleMap.set(prop, value);
                    if (target.style.textIndent !== specified)
                        return input + ' copied as ' + target.style.textIndent;
                    const resolved = getComputedStyle(target).textIndent;
                    if (resolved !== computed) return input + ' computed as ' + resolved;
                }
                for (const invalid of ['hanging', 'each-line 1px each-line', '1px hanging 2px']) {
                    if (CSS.supports(prop, invalid)) return 'accepted ' + invalid;
                }
                target.attributeStyleMap.set(prop, CSS.px(3));
                const simple = target.attributeStyleMap.get(prop);
                return simple instanceof CSSUnitValue && simple.value === 3 && simple.unit === 'px'
                    ? 'ok' : 'lost simple length';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn css_style_property_maps_round_trip_grid_auto_flow_with_repeated_tracks() {
    let mut vm = new_parsed_test_vm(
        "https://typed-grid-shorthand.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const element = document.createElement("div");
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(".grid {}");
  const rule = sheet.cssRules[0];
  for (const [css, track, value] of [
    ["repeat(3, 80px) / auto-flow", "grid-template-rows", "repeat(3, 80px)"],
    ["auto-flow dense 10px / repeat(auto-fill, 2em)", "grid-template-columns", "repeat(auto-fill, 2em)"]
  ]) {
    element.style.grid = css;
    const parsed = CSSStyleValue.parse("grid", css);
    const entries = element.attributeStyleMap.getAll("grid");
    if (parsed.constructor !== CSSStyleValue || String(parsed) !== css ||
        entries.length !== 1 || entries[0].constructor !== CSSStyleValue || String(entries[0]) !== css)
      return "read " + css;
    rule.styleMap.set("grid", entries[0]);
    if (rule.style.grid !== css || rule.style.getPropertyValue(track) !== value ||
        String(rule.styleMap.get("grid")) !== css)
      return "copy " + css;
  }
  return "ok";
})()
"#,
        )
        .expect("grid should keep repeated tracks across inline and rule style maps");
    assert_eq!(result, "ok");
}

#[test]
fn break_keywords_round_trip_without_extending_page_break_shorthands() {
    let mut vm = new_parsed_test_vm("https://break.test/", "<!doctype html><div></div>");
    let result = vm.eval(r#"
            (() => {
                const target = document.querySelector('div');
                const avoids = ['avoid-page', 'avoid-column', 'avoid-region'];
                const breaks = ['column', 'recto', 'verso', 'region'];
                for (const suffix of ['before', 'after', 'inside']) {
                    const prop = 'break-' + suffix;
                    const legacy = 'page-' + prop;
                    const inside = suffix === 'inside';
                    for (const value of [...avoids, ...breaks]) {
                        if (inside && breaks.includes(value)) {
                            if (CSS.supports(prop, value)) return prop + ' accepted ' + value;
                            continue;
                        }
                        const parsed = CSSStyleValue.parse(prop, value.toUpperCase());
                        if (!(parsed instanceof CSSKeywordValue) || parsed.value !== value)
                            return prop + ' parsed ' + parsed;
                        target.attributeStyleMap.set(prop, new CSSKeywordValue(value));
                        for (const map of [target.attributeStyleMap, target.computedStyleMap()]) {
                            const keyword = map.get(prop);
                            if (!(keyword instanceof CSSKeywordValue) || keyword.value !== value)
                                return prop + ' read ' + keyword + ' for ' + value;
                        }
                        if (CSS.supports(legacy, value) || target.style.getPropertyValue(legacy) !== '')
                            return legacy + ' exposed ' + value;
                        target.style.setProperty(legacy, value);
                        if (target.style.getPropertyValue(prop) !== value)
                            return legacy + ' overwrote ' + value;
                    }
                    target.style.setProperty(legacy, 'always');
                    if (inside) {
                        if (CSS.supports(legacy, 'always')) return legacy + ' accepted always';
                    } else if (target.style.getPropertyValue(prop) !== 'page' ||
                               target.style.getPropertyValue(legacy) !== 'always') {
                        return legacy + ' lost always';
                    }
                }
                return 'ok';
            })()
            "#).expect("evaluate CSS break values");
    assert_eq!(result, "ok");
}

#[test]
fn scroll_snap_type_style_maps_retain_explicit_strictness() {
    let mut vm = new_parsed_test_vm(
        "https://scroll-snap-type.test/",
        "<!doctype html><style>div { scroll-snap-type: inline proximity }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'scroll-snap-type';
                const [first, second] = document.querySelectorAll('div');
                const rule = document.styleSheets[0].cssRules[0];
                const map = first.attributeStyleMap;
                const computed = first.computedStyleMap();
                const keyword = (value, text) => value instanceof CSSKeywordValue && value.value === text;
                const opaque = (value, text) => value.constructor === CSSStyleValue && String(value) === text;
                const pair = rule.styleMap.get(property);
                if (!opaque(pair, 'inline') || !opaque(computed.get(property), 'inline'))
                    return 'rule';
                for (const axis of ['none', 'x', 'y', 'block', 'inline', 'both']) {
                    map.set(property, new CSSKeywordValue(axis));
                    if (!keyword(map.get(property), axis) || !keyword(computed.get(property), axis))
                        return axis;
                }
                map.set(property, pair);
                if (!opaque(map.getAll(property)[0], 'inline') || !opaque(computed.get(property), 'inline'))
                    return 'copy from rule';
                second.attributeStyleMap.set(property, map.get(property));
                if (!opaque(second.attributeStyleMap.get(property), 'inline') ||
                    second.style.scrollSnapType !== 'inline' || getComputedStyle(first).scrollSnapType !== 'inline')
                    return 'copy from element';
                first.style.scrollSnapType = 'inline';
                if (!keyword(map.get(property), 'inline') || !keyword(computed.get(property), 'inline'))
                    return 'implicit strictness';
                map.set(property, CSSStyleValue.parse(property, 'x mandatory'));
                if (!opaque(map.get(property), 'x mandatory')) return 'mandatory';
                try {
                    map.set(property, new CSSKeywordValue('inline proximity'));
                    return 'accepted two keywords';
                } catch (error) {
                    if (!(error instanceof TypeError)) throw error;
                }
                return first.style.scrollSnapType;
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "x mandatory");
}

#[test]
fn overflow_clip_margin_style_maps_preserve_box_length_and_pair() {
    let mut vm = new_parsed_test_vm(
        "https://overflow-clip-margin.test/",
        "<!doctype html><style>div { overflow-clip-margin: padding-box 0px }</style><div></div><div></div>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
                const property = 'overflow-clip-margin';
                const [first, second] = document.querySelectorAll('div');
                const map = first.attributeStyleMap;
                const computed = first.computedStyleMap();
                const pair = document.styleSheets[0].cssRules[0].styleMap.get(property);
                const opaque = (value, text) => value.constructor === CSSStyleValue && String(value) === text;
                const padding = value => value instanceof CSSKeywordValue && value.value === 'padding-box';
                const pixels = (value, number) =>
                    value instanceof CSSUnitValue && value.unit === 'px' && value.value === number;
                if (!opaque(pair, '0px') || !opaque(computed.get(property), '0px')) return 'rule';
                map.set(property, new CSSKeywordValue('padding-box'));
                if (!padding(map.get(property)) || !padding(computed.get(property)) ||
                    first.style.getPropertyValue(property) !== '0px') return 'box';
                map.set(property, CSS.px(0));
                if (!pixels(map.get(property), 0) || !pixels(computed.get(property), 0)) return 'length';
                map.set(property, pair);
                if (!opaque(map.getAll(property)[0], '0px') || !opaque(computed.get(property), '0px'))
                    return 'copy from rule';
                const other = second.attributeStyleMap;
                other.set(property, CSSStyleValue.parse(property, '0px border-box'));
                if (!opaque(other.get(property), 'border-box')) return 'reverse order';
                map.set(property, CSS.px(-4));
                if (!pixels(map.get(property), -4) || !pixels(computed.get(property), -4)) return 'signed';
                first.style.setProperty(property, 'calc(1px - 3px)');
                if (!pixels(computed.get(property), -2)) return 'calculation';
                try {
                    map.set(property, CSS.percent(5));
                    return 'accepted percentage';
                } catch (error) {
                    if (!(error instanceof TypeError)) throw error;
                }
                return getComputedStyle(first).getPropertyValue(property);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "-2px");
}

#[test]
fn css_style_property_maps_preserve_angle_operands_until_computation() {
    let mut vm = new_parsed_test_vm("https://typed-angles.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement("div"));
  const map = el.attributeStyleMap;
  const property = "offset-rotate";
  for (const input of [
    CSS.rad(3.14),
    new CSSMathSum(CSS.rad(0), CSS.deg(0)),
    new CSSMathSum(CSS.turn(0.25), CSS.grad(25), CSS.rad(0.5)),
  ]) {
    const expected = input.to("deg").value;
    map.set(property, input);
    const computed = el.computedStyleMap().get(property);
    if (computed.unit !== "deg" || !(Math.abs(computed.value - expected) <= 1e-5))
      throw new Error("wrong computed angle for " + input + ": " + computed.value);
    if (!map.get(property).equals(input)) throw new Error("lost angle operands for " + input);
  }
  return true;
})()
"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn typed_scroll_margin_pairs_distinguish_identical_from_mixed_values() {
    let mut vm = new_parsed_test_vm("https://typed-om.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const out = [];
  for (const axis of ['inline', 'block']) {
    const property = 'scroll-margin-' + axis;
    const same = CSSStyleValue.parse(property, '3px 3px');
    const mixed = CSSStyleValue.parse(property, '3px 5px');
    out.push(same.toString(), mixed.toString());
  }
  return out.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "3px|3px 5px|3px|3px 5px");
}

#[test]
fn css_style_property_maps_retain_declared_units_until_the_declaration_changes() {
    let mut vm = new_parsed_test_vm(
        "https://css-declared-units.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_declared_snapshots.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_accept_percentage_units_without_weakening_type_checks() {
    let mut vm = new_parsed_test_vm(
        "https://css-percentages.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_percentage_writes.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_reject_unsupported_unparsed_storage_atomically() {
    let mut vm = new_storage_test_vm("https://css-style-map-unparsed.test/");
    assert_eq!(vm.eval(r#"(() => {
        const sheet = new CSSStyleSheet(); sheet.replaceSync('div { width: 2px; --x: old; }');
        const el = document.createElement('div'); el.style.cssText = 'width: 2px; --x: old;';
        for (const [style, map] of [[el.style, el.attributeStyleMap], [sheet.cssRules[0].style, sheet.cssRules[0].styleMap]]) {
            for (const [property, parts] of [['width', ['red']], ['width', ['10px']], ['width', []], ['--x', []]]) {
                const before = style.cssText;
                try { map.set(property, new CSSUnparsedValue(parts)); return false; }
                catch (e) { if (e.name !== 'NotSupportedError') throw e; }
                if (style.cssText !== before) return false;
            }
        }
        return true;
    })()"#).unwrap(), "true");
}
