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
