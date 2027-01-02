use super::*;

#[test]
fn css_unparsed_values_preserve_indexed_receivers_brands_and_fallback_graphs() {
    let mut vm = new_parsed_test_vm(
        "https://css-unparsed.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(vm.eval(include_str!("css_unparsed.js")).unwrap(), "true");
}

#[test]
fn css_unparsed_values_use_usv_strings_and_css_identifier_serialization() {
    let mut vm = new_storage_test_vm("https://css-unparsed-strings.test/");
    assert_eq!(
        vm.eval(include_str!("css_unparsed_strings.js")).unwrap(),
        "true"
    );
}

#[test]
fn computed_map_tracks_registration_changes_and_keeps_unparsed_snapshots() {
    let mut vm = new_parsed_test_vm(
        "https://typed-custom-map.test/",
        "<!doctype html><body style='--n: 25%; --copy: var(--n); --empty: ;'>",
    );
    assert_eq!(vm.eval(r#"
        (() => {
          const el = document.body;
          const map = el.computedStyleMap();
          const initial = map.get('--n');
          if (!(initial instanceof CSSUnparsedValue) || initial[0] !== '25%') return 'initial';
          if (map.get('--copy')[0] !== '25%' || String(map.get('--empty')) !== '') return 'substitution';
          const sheet = document.head.appendChild(document.createElement('style'));
          sheet.textContent = '@property --n { syntax: "<percentage>"; inherits: false; initial-value: 0% }';
          const typed = map.get('--n');
          if (!(typed instanceof CSSUnitValue) || typed.unit !== 'percent' || typed.value !== 25) return 'typed';
          sheet.remove();
          initial[0] = '30%';
          const current = new Map(map).get('--n')[0];
          if (!(current instanceof CSSUnparsedValue) || current[0] !== '25%') return 'current';
          if (String(initial) !== '30%' || typed.value !== 25) return 'mutation';
          return 'ok';
        })()
    "#).unwrap(), "ok");
}

#[test]
fn cyclic_custom_properties_recover_after_one_edge_is_replaced() {
    let mut vm = new_parsed_test_vm(
        "https://css.test/",
        r#"<!doctype html><body><div style="--a:var(--b);--b:var(--a);padding-left:var(--a,11px)"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.querySelector('div');
  const style = getComputedStyle(node);
  const result = [style.paddingLeft];
  node.style.setProperty('--b', '7px');
  result.push(style.paddingLeft);
  node.style.setProperty('--b', 'var(--a)');
  return [...result, style.paddingLeft].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "11px|7px|11px");
}
