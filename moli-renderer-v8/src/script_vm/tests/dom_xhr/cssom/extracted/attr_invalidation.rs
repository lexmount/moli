use super::*;

#[test]
fn computed_property_priority_ignores_important_inline_declarations() {
    let mut vm = new_parsed_test_vm(
        "https://computed-priority.test/",
        "<!doctype html><div style='color: red !important; --tone: blue !important'></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const div = document.querySelector('div');
  const computed = getComputedStyle(div);
  const before = getComputedStyle(div, '::before');
  let conversions = 0;
  const name = { toString() { conversions++; return 'color'; } };
  return JSON.stringify([
    div.style.getPropertyPriority('color'), div.style.getPropertyPriority('--tone'),
    computed.getPropertyPriority(name), computed.getPropertyPriority('--tone'),
    before.getPropertyPriority('color'), before.getPropertyPriority('--tone'),
    conversions
  ]);
})()
"#,
        )
        .expect("read priorities on authored and computed declarations");
    assert_eq!(result, r#"["important","important","","","","",1]"#);
}

#[test]
fn custom_property_priority_survives_css_text_reparse_and_substitution() {
    let mut vm = new_parsed_test_vm(
        "https://custom-property-priority-survives-css.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.body.appendChild(document.createElement('div'));
  const style = node.style;
  style.cssText = '--tone: red !important; --tone: green; --Tone: blue; color: var(--tone, var(--Tone))';
  const computed = getComputedStyle(node);
  style.cssText = style.cssText;
  const log = [computed.color, style.getPropertyPriority('--tone'), style.getPropertyPriority('--Tone')];
  style.removeProperty('--tone');
  return [...log, computed.color, style.getPropertyValue('--Tone')].join('|');
})()
"#,
        )
        .expect("reparse case-sensitive custom properties without losing priority");
    assert_eq!(result, "rgb(255, 0, 0)|important||rgb(0, 0, 255)|blue");
}

#[test]
fn style_attribute_value_is_shared_by_dom_readers() {
    let mut vm = new_storage_html_test_vm("https://style-attribute-readers.test/");
    assert_eq!(
        vm.eval(r#"
(() => {
  const el = document.createElement('div');
  const sheet = document.createElement('style');
  sheet.textContent = 'div[style*="height: 20px"] { color: rgb(0, 128, 0); }';
  document.head.append(sheet);
  document.body.append(el);
  if (el.hasAttribute('style') || el.matches('[style]')) throw new Error('missing style');
  const raw = 'width: 10px; /* preserve this */';
  el.setAttribute('style', raw);
  if (el.style.width !== '10px' || el.getAttribute('style') !== raw) throw new Error('raw style');
  const attr = el.getAttributeNode('style');
  el.style.height = '20px';
  const expected = 'width: 10px; height: 20px;';
  const values = [el.getAttribute('STYLE'), el.getAttributeNS(null, 'style'), attr.value,
    el.attributes.getNamedItemNS(null, 'style').value,
    el.cloneNode().getAttribute('style'), document.importNode(el).getAttribute('style')];
  if (values.some(value => value !== expected)) throw new Error(JSON.stringify(values));
  if (!el.matches('[style$="height: 20px;"]') || document.querySelector('[style]') !== el ||
      getComputedStyle(el).color !== 'rgb(0, 128, 0)') throw new Error('style selectors');
  for (const text of [el.outerHTML, new XMLSerializer().serializeToString(el)]) {
    if (!text.includes(`style="${expected}"`)) throw new Error(text);
  }
  el.style.cssText = '';
  if (!el.hasAttributeNS(null, 'style') || el.getAttribute('style') !== '' || !el.matches('[style=""]')) {
    throw new Error('empty style');
  }
  const xhtml = new DOMParser().parseFromString(
    '<div xmlns="http://www.w3.org/1999/xhtml" STYLE="case-sensitive"/>', 'application/xml'
  ).documentElement;
  if (xhtml.hasAttribute('style') || xhtml.getAttribute('STYLE') !== 'case-sensitive' ||
      xhtml.getAttributeNode('STYLE').value !== 'case-sensitive') {
    throw new Error('attribute names in XHTML must retain their case');
  }
  return 'ok';
})()
"#)
        .expect("DOM readers should observe the current inline style"),
        "ok"
    );
}

#[test]
fn attr_attribute_mutations_refresh_computed_values() {
    let mut vm = new_storage_html_test_vm("https://attr-invalidation.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const sheet = document.createElement('style');
  sheet.textContent = `
    .typed { z-index: attr(data-value type(<integer>), 7); }
    .raw { --text: attr(data-text, "missing"); }
    .inherited { --tone: attr(data-tone type(<color>), red); color: var(--tone); }
    .consumer { color: var(--tone); }
    .nested { z-index: attr(data-primary number, attr(data-secondary number, 5)); }
    .generated::before { content: "before"; color: attr(data-tone type(<color>), red); }
    .generated::after { content: "after"; color: attr(data-tone type(<color>), red); }
    .placeholder::placeholder { color: attr(data-tone type(<color>), red); }
  `;
  document.head.appendChild(sheet);
  const make = (className, tag = 'div') => {
    const element = document.createElement(tag);
    element.className = className;
    document.body.appendChild(element);
    return element;
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property);
  for (const inline of [false, true]) {
    const element = make(inline ? '' : 'typed');
    if (inline) element.style.zIndex = 'attr(data-value type(<integer>), 7)';
    const label = inline ? 'inline' : 'stylesheet';
    equal(value(element, 'z-index'), '7', label + ': missing fallback');
    element.setAttribute('data-value', '11');
    equal(value(element, 'z-index'), '11', label + ': add attribute');
    element.setAttribute('data-value', '13');
    equal(value(element, 'z-index'), '13', label + ': change attribute');
    equal(value(element, 'z-index'), '13', label + ': repeated read');
    element.dataset.value = '17';
    equal(value(element, 'z-index'), '17', label + ': dataset mutation');
    element.setAttribute('data-value', 'invalid');
    equal(value(element, 'z-index'), '7', label + ': invalid value fallback');
    element.removeAttribute('data-value');
    equal(value(element, 'z-index'), '7', label + ': remove attribute');
    element.setAttribute('DATA-VALUE', '19');
    equal(value(element, 'z-index'), '19', label + ': HTML attribute casing');
  }
  const raw = make('raw');
  equal(value(raw, '--text'), '"missing"', 'raw: missing fallback');
  raw.setAttribute('data-text', 'first');
  equal(value(raw, '--text'), '"first"', 'raw: add');
  raw.setAttribute('data-text', 'second');
  equal(value(raw, '--text'), '"second"', 'raw: change');
  raw.setAttribute('data-text', '');
  equal(value(raw, '--text'), '""', 'raw: empty attribute');
  raw.removeAttribute('data-text');
  equal(value(raw, '--text'), '"missing"', 'raw: remove');

  const parent = make('inherited');
  const child = make('consumer');
  parent.appendChild(child);
  equal(value(child, 'color'), 'rgb(255, 0, 0)', 'inherited: missing parent attribute');
  parent.setAttribute('data-tone', 'blue');
  equal(value(child, 'color'), 'rgb(0, 0, 255)', 'inherited: child read before parent');
  equal(value(parent, 'color'), 'rgb(0, 0, 255)', 'inherited: parent read');
  child.setAttribute('data-tone', 'green');
  equal(value(child, 'color'), 'rgb(0, 0, 255)', 'inherited: substitution stays on parent');
  parent.removeAttribute('data-tone');
  equal(value(child, 'color'), 'rgb(255, 0, 0)', 'inherited: parent fallback restored');

  const nested = make('nested');
  equal(value(nested, 'z-index'), '5', 'nested: both attributes absent');
  nested.setAttribute('data-secondary', '23');
  equal(value(nested, 'z-index'), '23', 'nested: add fallback attribute');
  nested.setAttribute('data-primary', '29');
  equal(value(nested, 'z-index'), '29', 'nested: primary overrides fallback');
  nested.setAttribute('data-secondary', '31');
  equal(value(nested, 'z-index'), '29', 'nested: unused fallback mutation');
  nested.removeAttribute('data-primary');
  equal(value(nested, 'z-index'), '31', 'nested: fallback dependency reactivated');

  CSS.registerProperty({name: '--attr-index', syntax: '<integer>', inherits: true, initialValue: '3'});
  const registeredParent = make('');
  const registeredChild = make('');
  registeredParent.style.setProperty('--attr-index', 'attr(data-value type(<integer>), 7)');
  registeredChild.style.zIndex = 'var(--attr-index)';
  registeredParent.appendChild(registeredChild);
  equal(value(registeredChild, 'z-index'), '7', 'registered: missing parent attribute');
  registeredParent.setAttribute('data-value', '37');
  equal(value(registeredChild, 'z-index'), '37', 'registered: inherited computed value changes');
  registeredParent.removeAttribute('data-value');
  equal(value(registeredChild, 'z-index'), '7', 'registered: fallback restored');

  const generated = make('generated');
  const placeholder = make('placeholder', 'input');
  placeholder.placeholder = 'hint';
  for (const [element, pseudo, label] of [
    [generated, '::before', 'before'],
    [generated, '::after', 'after'],
    [placeholder, '::placeholder', 'placeholder'],
  ]) {
    equal(value(element, 'color', pseudo), 'rgb(255, 0, 0)', label + ': missing fallback');
    element.setAttribute('data-tone', 'blue');
    equal(value(element, 'color', pseudo), 'rgb(0, 0, 255)', label + ': originating attribute changes');
    element.removeAttribute('data-tone');
    equal(value(element, 'color', pseudo), 'rgb(255, 0, 0)', label + ': originating attribute removed');
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("attr invalidation probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 43, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn dir_mutation_refreshes_auto_ancestor_and_attr_dependent_pseudo() {
    let mut vm = new_parsed_test_vm(
        "https://attr-dir-invalidation.test/",
        r#"<!doctype html>
        <style>#subject::before { content: "marker"; --authored-dir: attr(dir, "unset"); }</style>
        <div id="parent" dir="auto"><span id="subject">ת</span>abc</div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.getElementById('parent');
  const subject = document.getElementById('subject');
  const read = () => [
    getComputedStyle(parent).direction,
    getComputedStyle(subject, '::before').getPropertyValue('--authored-dir'),
  ].join(':');
  const initial = read();
  subject.dir = 'ltr';
  const updated = read();
  subject.removeAttribute('dir');
  return [initial, updated, read()].join('|');
})()
"#,
        )
        .expect("dir mutation should update both style dependencies");
    assert_eq!(result, r#"rtl:"unset"|ltr:"ltr"|rtl:"unset""#);
}
#[test]
fn cssom_style_attribute_updates_value_selectors_after_retained_resolution() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-style-attribute-selector.test/",
        r#"<!doctype html>
        <style>
          #probe { color: red; }
          #parent:has(#box[style*="blue"]) > #probe { color: green; }
        </style>
        <div id="parent"><div id="box"></div><span id="probe">text</span></div>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            const box = document.getElementById('box');
            const probe = document.getElementById('probe');
            const colors = [getComputedStyle(probe).color];
            box.style.color = 'blue';
            colors.push(getComputedStyle(probe).color);
            box.style.color = 'red';
            colors.push(getComputedStyle(probe).color);
            colors.join('/')
        "#
        )
        .unwrap(),
        "rgb(255, 0, 0)/rgb(0, 128, 0)/rgb(255, 0, 0)",
    );
}

#[test]
fn attr_resolves_html_case_and_native_namespaces() {
    let mut vm = new_storage_html_test_vm("https://attr-namespace.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const ordinary = document.createElement('div'); document.body.appendChild(ordinary);
  ordinary.setAttribute('data-length', '5px');
  ordinary.style.marginLeft = 'attr(DATA-LENGTH type(<length>), 0px)';
  const property = (element, name) => getComputedStyle(element).getPropertyValue(name);
  equal(property(ordinary, 'margin-left'), '5px', 'HTML attribute names fold ASCII case');
  ordinary.setAttribute('data-length', '20px');
  equal(property(ordinary, 'margin-left'), '20px', 'HTML folded attribute dependency invalidates');
  ordinary.setAttributeNS('urn:container-attr', 'ns:data-length', '30px');
  equal(property(ordinary, 'margin-left'), '20px', 'null namespace keeps the unnamespaced value');
  ordinary.removeAttribute('data-length');
  equal(property(ordinary, 'margin-left'), '0px', 'null namespace does not select a namespaced attribute');
  ordinary.style.marginLeft = 'attr(data-length type(<length>), 0px)';
  equal(property(ordinary, 'margin-left'), '0px', 'lowercase null namespace also stays exact');
  const namespaced = document.createElement('style');
  namespaced.textContent = '@namespace ns url(urn:container-attr); #namespace-target { margin-left: attr(ns|data-length type(<length>), 0px); }';
  document.head.appendChild(namespaced); ordinary.style.marginLeft = ''; ordinary.id = 'namespace-target';
  equal(property(ordinary, 'margin-left'), '30px', 'explicit namespace value');
  ordinary.setAttributeNS('urn:container-attr', 'ns:data-length', '40px');
  equal(property(ordinary, 'margin-left'), '40px', 'qualified attribute dependency invalidates');
  ordinary.removeAttributeNS('urn:container-attr', 'data-length');
  equal(property(ordinary, 'margin-left'), '0px', 'explicit namespace removal');
  ordinary.remove(); namespaced.remove();
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); document.body.appendChild(svg);
  svg.setAttribute('DATA-NUM', '0.5'); svg.style.opacity = 'attr(data-num number, 0)';
  equal(property(svg, 'opacity'), '0', 'SVG attribute names remain case sensitive');
  svg.setAttribute('data-num', '0.7');
  equal(property(svg, 'opacity'), '0.7', 'SVG lowercase attribute added');
  svg.setAttribute('DATA-NUM', '0.9');
  equal(property(svg, 'opacity'), '0.7', 'SVG uppercase attribute stays distinct');
  svg.style.opacity = 'attr(DATA-NUM number, 0)';
  equal(property(svg, 'opacity'), '0.9', 'SVG uppercase name selected explicitly');
  svg.setAttribute('DATA-NUM', '0.4');
  equal(property(svg, 'opacity'), '0.4', 'SVG exact dependency invalidates');
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("attr namespace probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 13, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn attr_mutations_refresh_cached_lazy_pseudos_with_html_name_folding() {
    let mut vm = new_parsed_test_vm(
        "https://attr-pseudo-invalidation.test/",
        r#"<!doctype html>
        <style>
          #input::placeholder, #details::details-content, #item::marker, #vector::marker {
            color: attr(DATA-TONE type(<color>), red);
          }
          #vector { display: list-item; }
        </style>
        <input id="input" placeholder="hint">
        <details id="details">content</details>
        <ul><li id="item">label</li></ul>
        <svg id="vector"></svg>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const colors = (id, pseudo) => {
    const element = document.getElementById(id);
    const read = () => getComputedStyle(element, pseudo).color;
    const result = [read()];
    element.setAttribute('DATA-TONE', 'blue');
    result.push(read());
    element.setAttribute('data-tone', 'green');
    result.push(read());
    element.removeAttribute('data-tone');
    result.push(read());
    element.removeAttribute('DATA-TONE');
    result.push(read());
    return result;
  };
  return JSON.stringify({
    placeholder: colors('input', '::placeholder'),
    details: colors('details', '::details-content'),
    marker: colors('item', '::marker'),
    svgMarker: colors('vector', '::marker'),
  });
})()
"#,
        )
        .expect("computed pseudo styles should be observable");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let red = "rgb(255, 0, 0)";
    let blue = "rgb(0, 0, 255)";
    let green = "rgb(0, 128, 0)";
    for pseudo in ["placeholder", "details", "marker"] {
        assert_eq!(
            result[pseudo],
            serde_json::json!([red, blue, green, red, red]),
            "{pseudo}"
        );
    }
    assert_eq!(
        result["svgMarker"],
        serde_json::json!([red, blue, blue, blue, red])
    );
}

#[test]
fn attr_numeric_units_preserve_signs_exponents_and_precision() {
    let mut vm = new_storage_html_test_vm("https://attr-number-units.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property).trim();
  const corpus = [
    ['plain', '23', '23'],
    ['fraction', '.5', '.5'], ['positive sign', '+23', '+23'],
    ['negative number', '-23', '-23'], ['negative zero', '-0', '-0'],
    ['exponent', '2.5e1', '2.5e1'],
    ['large finite exponent', '1e30', '1e30'], ['small finite exponent', '1e-30', '1e-30'],
    ['overflow', '1e1000', '3.4028235e38'],
  ];
  for (const [label, input, number] of corpus) {
    for (const [unit, property] of [['px', 'margin-left'], ['%', 'opacity'],
                                    ['s', 'transition-duration'], ['number', 'font-weight']]) {
      const suffix = unit === 'number' ? '' : unit;
      const element = document.createElement('div');
      const reference = document.createElement('div');
      document.body.append(element, reference);
      element.setAttribute('data-num', input);
      element.style.setProperty(property, 'attr(data-num ' + unit + ', 7' + suffix + ')');
      reference.style.setProperty('--unit-reference', (number === null ? '7' : number) + suffix);
      reference.style.setProperty(property, 'var(--unit-reference)');
      const actual = value(element, property), expected = value(reference, property);
      equal(actual, expected, label + ': ' + unit);
      element.remove(); reference.remove();
    }
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("attr numeric unit probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 36, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn attr_numeric_units_fall_back_for_non_numeric_values() {
    let mut vm = new_storage_html_test_vm("https://attr-number-units.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property).trim();
  const corpus = [
    ['dimension', '23px', null],
    ['empty', '', null], ['whitespace only', '\t\r\n\f', null],
    ['calc', 'calc(1 + 2)', null], ['var', 'var(--number)', null],
    ['NaN', 'NaN', null], ['infinity identifier', 'Infinity', null], ['NUL', '\u000023', null],
  ];
  for (const [label, input, number] of corpus) {
    for (const [unit, property] of [['px', 'margin-left'], ['%', 'opacity'],
                                    ['s', 'transition-duration'], ['number', 'font-weight']]) {
      const suffix = unit === 'number' ? '' : unit;
      const element = document.createElement('div');
      const reference = document.createElement('div');
      document.body.append(element, reference);
      element.setAttribute('data-num', input);
      element.style.setProperty(property, 'attr(data-num ' + unit + ', 7' + suffix + ')');
      reference.style.setProperty('--unit-reference', (number === null ? '7' : number) + suffix);
      reference.style.setProperty(property, 'var(--unit-reference)');
      const actual = value(element, property), expected = value(reference, property);
      equal(actual, expected, label + ': ' + unit);
      element.remove(); reference.remove();
    }
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("attr numeric unit probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 32, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn attr_number_z_index_preserves_the_integer_token_flag() {
    let mut vm = new_storage_html_test_vm("https://attr-number-units.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property).trim();
  for (const number of ['23', '23.0', '2.3e1']) {
    const element = document.createElement('div'), reference = document.createElement('div');
    document.body.append(element, reference);
    element.setAttribute('data-num', number + ' /**/');
    element.style.zIndex = 'attr(data-num number, 7)';
    reference.style.zIndex = number;
    equal(value(element, 'z-index'), value(reference, 'z-index'), 'integer token flag: ' + number);
    element.remove(); reference.remove();
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("attr numeric unit probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 3, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn custom_properties_resolve_attr_var_and_env_fallbacks() {
    let mut vm = new_storage_html_test_vm("https://typed-attr-fallback.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const attributes = {
    'data-number': '23', 'data-other': '31', 'data-present': '29', 'data-invalid': 'bad',
  };
  const make = () => {
    const element = document.createElement('div');
    for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
    document.body.appendChild(element);
    return element;
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property);
  for (const [label, expression, expected] of [
    ['custom attr fallback', 'attr(data-missing type(<integer>), attr(data-number type(<integer>), 5))', '23'],
    ['custom var fallback', 'var(--missing, attr(data-number type(<integer>), 5))', '23'],
    ['custom env fallback', 'env(moli-unknown-environment, attr(data-number type(<integer>), 5))', '23'],
    ['custom invalid fallback', 'attr(data-missing type(<integer>), attr(data-invalid type(<integer>), 7))', '7'],
  ]) {
    const element = make();
    element.style.setProperty('--probe', expression);
    equal(value(element, '--probe'), expected, label);
    element.remove();
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("typed attr fallback probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 4, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn typed_attr_cycles_depend_on_the_selected_fallback() {
    let mut vm = new_storage_html_test_vm("https://typed-attr-fallback.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const attributes = {
    'data-present': '29',
    'data-cycle': 'attr(data-cycle type(*))', 'data-dead-var': 'var(--dead)',
  };
  const make = () => {
    const element = document.createElement('div');
    for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
    element.style.setProperty('--dead', 'var(--dead)');
    document.body.appendChild(element);
    return element;
  };
  const value = (element, property, pseudo) =>
    getComputedStyle(element, pseudo).getPropertyValue(property);
  for (const [label, expression, expected] of [
    ['used attribute cycle', 'attr(data-missing type(<integer>), attr(data-cycle type(<integer>), 7))', '7'],
    ['unused attribute cycle', 'attr(data-present type(<integer>), attr(data-cycle type(<integer>), 7))', '29'],
    ['used cycle inside var fallback', 'var(--missing, attr(data-cycle type(<integer>), 7))', '7'],
    ['invalid custom variable inside attribute', 'attr(data-missing type(<integer>), attr(data-dead-var type(<integer>), 7))', '7'],
  ]) {
    const element = make();
    element.style.zIndex = expression;
    equal(value(element, 'z-index'), expected, label);
    element.remove();
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("typed attr fallback probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 4, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn attr_custom_properties_serialize_typed_and_untyped_values() {
    let mut vm = new_storage_html_test_vm("https://typed-attr-security.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const source = 'https://attribute-value.test/private.png';
  const url = 'url(' + source + ')';
  const valid = [
    ['default string', '', url, JSON.stringify(url)],
    ['raw string', ' raw-string', url, JSON.stringify(url)],
    ['typed string', ' type(<string>)', JSON.stringify(source), JSON.stringify(source)],
    ['number', ' type(<number>)', '12', '12'],
    ['length', ' type(<length>)', '5px', '5px'],
    ['percentage', ' type(<percentage>)', '25%', '25%'],
    ['custom ident', ' type(<custom-ident>)', 'allowed', 'allowed'],
    ['universal token stream', ' type(*)', url, url],
    ['literal url keyword', ' type(url)', 'url', 'url'],
  ];
  for (const [label, type, value, expected] of valid) {
    const element = document.createElement('div');
    element.setAttribute('data-value', value);
    element.style.setProperty('--probe', 'attr(data-value' + type + ')');
    document.body.appendChild(element);
    equal(getComputedStyle(element).getPropertyValue('--probe'), expected, label);
    element.remove();
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("typed attr probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 9, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}

#[test]
fn typed_attr_image_values_serialize_before_property_substitution() {
    let mut vm = new_storage_html_test_vm("https://typed-attr-security.test/page.html");
    let result = vm
        .eval(
            r#"
(() => {
  let checks = 0;
  const failures = [];
  const equal = (actual, expected, label) => {
    checks++;
    if (actual !== expected) failures.push({label, actual, expected});
  };
  const source = 'https://attribute-value.test/private.png';
  const url = 'url(' + source + ')';
  const images = [
    ['image URL', '<image>', url, 'url("' + source + '")'],
    ['image set URL', '<image>', 'image-set(' + url + ' 1x)', 'image-set(url("' + source + '") 1x)'],
    ['image list', '<image>#', 'linear-gradient(black, white), ' + url,
     'linear-gradient(black, white), url("' + source + '")'],
  ];
  for (const [label, syntax, value, expected] of images) {
    const element = document.createElement('div');
    element.setAttribute('data-value', value);
    document.body.appendChild(element);
    element.style.setProperty('--probe', 'attr(data-value type(' + syntax + '))');
    equal(getComputedStyle(element).getPropertyValue('--probe'), expected, label + ': valid image syntax');
    element.style.setProperty('--probe', 'attr(data-value type(' + syntax + '), SAFE)');
    equal(getComputedStyle(element).getPropertyValue('--probe'), expected, label + ': fallback not selected');
    element.style.backgroundImage = 'var(--probe)';
    equal(getComputedStyle(element).backgroundImage, 'none', label + ': image URL stays attr tainted');
    element.remove();
  }
  return JSON.stringify({checks, failures});
})()
"#,
        )
        .expect("typed attr probe should evaluate");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["checks"], 9, "{result}");
    assert_eq!(result["failures"], serde_json::json!([]), "{result}");
}
