use super::*;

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
