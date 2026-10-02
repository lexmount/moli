use super::*;

#[test]
fn form_and_label_string_writes_preserve_attribute_on_conversion_failure() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const form = document.createElement('form');
        const label = document.createElement('label');
        for (const [el, member, attr] of [
            [form,'name','name'], [form,'action','action'], [form,'acceptCharset','accept-charset'],
            [form,'autocomplete','autocomplete'], [form,'encoding','enctype'], [form,'enctype','enctype'],
            [label,'htmlFor','for']
        ]) {
            el[member] = null;
            if (el.getAttribute(attr) !== 'null') return member + ' null';
            const marker = {};
            let calls = 0;
            try {
                el[member] = { toString() { calls++; throw marker; } };
                return member + ' throw';
            } catch (e) { if (e !== marker || calls !== 1) return member + ' exception'; }
            if (el.getAttribute(attr) !== 'null') return member + ' changed';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn form_autocomplete_reads_the_current_keyword_with_an_on_default() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        for (const doc of [document, document.implementation.createHTMLDocument('')]) {
            const form = doc.createElement('form');
            if (form.autocomplete !== 'on') return 'missing';
            for (const [raw, expected] of [['OfF', 'off'], [' off', 'on'], ['off ', 'on'],
                                           ['email', 'on'], ['', 'on'], ['OFF', 'off']]) {
                form.autocomplete = raw;
                if (form.autocomplete !== expected || form.getAttribute('autocomplete') !== raw)
                    return 'keyword: ' + raw;
            }
            form.removeAttribute('autocomplete');
            if (form.autocomplete !== 'on') return 'removed';
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn form_autocomplete_content_reflection() {
    let mut vm =
        new_storage_test_vm("https://reflected-form-autocomplete-content-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["form", "autocomplete", "autocomplete", "off", "off", "on", "off"], ["input", "autocomplete", "autocomplete", "username", "email", "", "email"], ["textarea", "autocomplete", "autocomplete", "username", "email", "", "email"]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn html_name_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} missing on prototype`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const owners = [
                [HTMLAnchorElement.prototype, document.createElement("a"), "anchor"],
                [HTMLButtonElement.prototype, document.createElement("button"), "button"],
                [HTMLDetailsElement.prototype, document.createElement("details"), "details"],
                [HTMLEmbedElement.prototype, document.createElement("embed"), "embed"],
                [HTMLFieldSetElement.prototype, document.createElement("fieldset"), "fieldset"],
                [HTMLFormElement.prototype, document.createElement("form"), "form"],
                [HTMLFrameElement.prototype, document.createElement("frame"), "frame"],
                [HTMLIFrameElement.prototype, document.createElement("iframe"), "iframe"],
                [HTMLImageElement.prototype, document.createElement("img"), "image"],
                [HTMLInputElement.prototype, document.createElement("input"), "input"],
                [HTMLMapElement.prototype, document.createElement("map"), "map"],
                [HTMLMetaElement.prototype, document.createElement("meta"), "meta"],
                [HTMLObjectElement.prototype, document.createElement("object"), "object"],
                [HTMLOutputElement.prototype, document.createElement("output"), "output"],
                [HTMLParamElement.prototype, document.createElement("param"), "param"],
                [HTMLSelectElement.prototype, document.createElement("select"), "select"],
                [HTMLSlotElement.prototype, document.createElement("slot"), "slot"],
                [HTMLTextAreaElement.prototype, document.createElement("textarea"), "textarea"]
              ];

              for (const [prototype, element, label] of owners) {
                accessor(prototype, "name");
                assert(!own(element, "name"), `${label} name should not be own`);
                element.name = `${label}-name`;
                assert(element.name === `${label}-name`, `${label} name behavior`);
                assert(element.getAttribute("name") === `${label}-name`, `${label} name reflection`);
              }

              const div = document.createElement("div");
              const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
              assert(Object.getOwnPropertyDescriptor(Element.prototype, "name") === undefined, "Element name absent");
              assert(Object.getOwnPropertyDescriptor(HTMLElement.prototype, "name") === undefined, "HTMLElement name absent");
              assert(!("name" in div), "plain HTMLElement name absent");
              assert(!("name" in svg), "SVGElement name absent");
              return "ok";
            })()
            "#,
        )
        .expect("HTML name accessor prototype probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn button_value_descriptor_checks_receiver_and_reloads_after_removal() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const button = document.createElement('button');
        const {get, set} = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, 'value');
        const marker = {};
        let calls = 0;
        const value = { toString() { calls++; throw marker; } };
        try { set.call(document.createElement('input'), value); return 'receiver'; }
        catch (e) { if (!(e instanceof TypeError) || calls) return 'order'; }
        button.value = null;
        try { set.call(button, value); return 'conversion'; }
        catch (e) { if (e !== marker || calls !== 1) return 'exception'; }
        if (button.getAttribute('value') !== 'null') return 'mutation';
        button.setAttribute('value', ' a  b ');
        if (get.call(button) !== ' a  b ') return 'live';
        button.removeAttribute('value');
        return get.call(button) === '' ? 'ok' : 'removed';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn button_value_accessor_live_on_owner_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://button-value-owner-prototype.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const descriptor = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, "value");
  assert(!!descriptor, "HTMLButtonElement.value descriptor missing");
  assert(typeof descriptor.get === "function", "value getter");
  assert(typeof descriptor.set === "function", "value setter");
  assert(descriptor.enumerable === true, "value enumerable");
  assert(descriptor.configurable === true, "value configurable");
  assert(!own(HTMLElement.prototype, "value"), "value should not live on HTMLElement");
  assert(!("value" in document.createElement("div")), "value should not be on div");

  const button = document.createElement("button");
  document.body.append(button);
  assert(!own(button, "value"), "button.value should not be own before set");
  button.value = "go";
  assert(button.value === "go", "button.value getter");
  assert(button.getAttribute("value") === "go", "button value attr");
  assert(!own(button, "value"), "button.value should not be own after set");
  assert(delete button.value, "delete button.value");
  assert(!own(button, "value"), "button.value should stay inherited");
  assert(button.value === "go", "button.value after delete");
  return "ok";
})()
"#,
        )
        .expect("button value owner prototype accessor should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn form_control_value_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://form-control-values-owner-prototype.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const accessor = (prototype, name, hasSetter) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert((typeof descriptor.set === "function") === hasSetter, `${name} setter`);
    assert(descriptor.enumerable === true, `${name} enumerable`);
    assert(descriptor.configurable === true, `${name} configurable`);
  };

  accessor(HTMLInputElement.prototype, "value", true);
  accessor(HTMLInputElement.prototype, "defaultValue", true);
  accessor(HTMLTextAreaElement.prototype, "value", true);
  accessor(HTMLTextAreaElement.prototype, "defaultValue", true);
  accessor(HTMLOutputElement.prototype, "value", true);
  accessor(HTMLOutputElement.prototype, "defaultValue", true);
  accessor(HTMLOptionElement.prototype, "value", true);
  accessor(HTMLOptionElement.prototype, "text", true);
  accessor(HTMLOptionElement.prototype, "defaultSelected", true);
  accessor(HTMLOptionElement.prototype, "disabled", true);
  accessor(HTMLOptionElement.prototype, "form", false);
  accessor(HTMLOptionElement.prototype, "index", false);
  assert(!Object.getOwnPropertyDescriptor(HTMLOptionElement.prototype, "name"), "HTMLOptionElement.name should be absent");
  accessor(HTMLOptionElement.prototype, "selected", true);
  accessor(HTMLSelectElement.prototype, "length", true);
  accessor(HTMLSelectElement.prototype, "options", false);
  accessor(HTMLSelectElement.prototype, "selectedOptions", false);
  accessor(HTMLSelectElement.prototype, "selectedIndex", true);
  accessor(HTMLSelectElement.prototype, "value", true);
  accessor(HTMLSelectElement.prototype, "disabled", true);
  accessor(HTMLSelectElement.prototype, "multiple", true);
  accessor(HTMLSelectElement.prototype, "required", true);
  accessor(HTMLSelectElement.prototype, "size", true);

  const input = document.createElement("input");
  const textarea = document.createElement("textarea");
  const output = document.createElement("output");
  const form = document.createElement("form");
  const select = document.createElement("select");
  const option = document.createElement("option");
  select.append(option);
  form.append(select);
  document.body.append(input, textarea, output, form);

  for (const [element, names] of [
    [input, ["value", "defaultValue"]],
    [textarea, ["value", "defaultValue"]],
    [output, ["value", "defaultValue"]],
    [option, ["value", "text", "defaultSelected", "disabled", "form", "index", "selected"]],
    [select, ["length", "options", "selectedOptions", "selectedIndex", "value", "disabled", "multiple", "required", "size"]]
  ]) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
    }
  }

  input.value = "typed";
  input.defaultValue = "seed";
  textarea.value = "body";
  textarea.defaultValue = "default body";
  output.value = "shown";
  output.defaultValue = "fallback";
  option.value = "choice";
  option.text = "Choice";
  option.defaultSelected = true;
  option.disabled = true;
  option.selected = true;
  select.disabled = true;
  select.multiple = true;
  select.required = true;
  select.size = 4;
  select.value = "choice";
  select.selectedIndex = 0;
  select.length = 2;

  assert(input.value === "typed", "input value");
  assert(input.defaultValue === "seed", "input defaultValue");
  assert(textarea.value === "body", "textarea value");
  assert(textarea.defaultValue === "default body", "textarea defaultValue");
  assert(output.value === "shown", "output value");
  assert(output.defaultValue === "fallback", "output defaultValue");
  assert(option.value === "choice", "option value");
  assert(option.text === "Choice", "option text");
  assert(option.defaultSelected === true && option.hasAttribute("selected"), "option defaultSelected");
  assert(option.disabled === true && option.hasAttribute("disabled"), "option disabled");
  assert(option.form === form, "option form");
  assert(option.index === 0, "option index");
  assert(option.selected === true, "option selected");
  assert(select.value === "choice", "select value");
  assert(select.selectedIndex === 0, "select selectedIndex");
  assert(select.length === 2, "select length");
  assert(select.disabled === true && select.hasAttribute("disabled"), "select disabled");
  assert(select.multiple === true && select.hasAttribute("multiple"), "select multiple");
  assert(select.required === true && select.hasAttribute("required"), "select required");
  assert(select.size === 4, "select size");

  for (const [element, names] of [
    [input, ["value", "defaultValue"]],
    [textarea, ["value", "defaultValue"]],
    [output, ["value", "defaultValue"]],
    [option, ["value", "text", "defaultSelected", "disabled", "form", "index", "selected"]],
    [select, ["length", "options", "selectedOptions", "selectedIndex", "value", "disabled", "multiple", "required", "size"]]
  ]) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own after set`);
      assert(delete element[name], `delete ${element.localName}.${name}`);
      assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
    }
  }

  assert(input.value === "typed", "input value after delete");
  assert(input.defaultValue === "seed", "input defaultValue after delete");
  assert(textarea.value === "body", "textarea value after delete");
  assert(textarea.defaultValue === "default body", "textarea defaultValue after delete");
  assert(output.value === "shown", "output value after delete");
  assert(output.defaultValue === "fallback", "output defaultValue after delete");
  assert(option.value === "choice", "option value after delete");
  assert(option.text === "Choice", "option text after delete");
  assert(option.defaultSelected === true, "option defaultSelected after delete");
  assert(option.disabled === true, "option disabled after delete");
  assert(option.form === form, "option form after delete");
  assert(option.index === 0, "option index after delete");
  assert(option.selected === true, "option selected after delete");
  assert(select.value === "choice", "select value after delete");
  assert(select.selectedIndex === 0, "select selectedIndex after delete");
  assert(select.length === 2, "select length after delete");
  assert(select.disabled === true, "select disabled after delete");
  assert(select.multiple === true, "select multiple after delete");
  assert(select.required === true, "select required after delete");
  assert(select.size === 4, "select size after delete");
  return "ok";
})()
"#,
        )
        .expect("form control value owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn select_element_members_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://select-receiver-brand.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const makeOption = (id, value) => {
    const option = document.createElement("option");
    option.id = id;
    option.value = value;
    option.text = value;
    return option;
  };

  const select = document.createElement("select");
  const first = makeOption("first", "a");
  const second = makeOption("second", "b");
  select.append(first, second);
  document.body.append(select);

  const input = document.createElement("input");
  const option = document.createElement("option");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, input, option];

  const cases = [
    ["disabled", true, value => value === true],
    ["multiple", true, value => value === true],
    ["required", true, value => value === true],
    ["size", 3, value => value === 3],
    ["length", 2, value => value === 2],
    ["selectedIndex", 0, value => value === 0],
    ["value", "a", value => value === "a"]
  ];
  for (const [name, value, check] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    descriptor.set.call(select, value);
    assert(check(descriptor.get.call(select)), `${name} valid receiver`);
    assert(!own(select, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }

  for (const [name, check] of [
    ["options", value => value.length === 2 && value[0] === first],
    ["selectedOptions", value => value.length === 1 && value[0] === first]
  ]) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(descriptor.set === undefined, `${name} readonly`);
    assert(check(descriptor.get.call(select)), `${name} valid receiver`);
    assert(!own(select, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
    }
  }

  const third = makeOption("third", "c");
  const methods = [
    ["item", [0], value => value === first],
    ["namedItem", ["first"], value => value === first],
    ["add", [third], value => value === undefined && select.length === 3],
    ["remove", [2], value => value === undefined && select.length === 2]
  ];
  for (const [name, args, check] of methods) {
    const method = HTMLSelectElement.prototype[name];
    assert(typeof method === "function", `${name} method`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => method.call(receiver, ...args)), `${name} method receiver`);
    }
    assert(check(method.call(select, ...args)), `${name} valid receiver`);
    assert(!own(select, name), `${name} should stay inherited`);
  }
  return "ok";
})()
"#,
        )
        .expect("select receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn option_text_normalizes_ascii_whitespace_without_changing_child_data() {
    let mut vm = new_parsed_test_vm(
        "https://option-text-normalizes-ascii-whitespace-without.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const text = Object.getOwnPropertyDescriptor(child.HTMLOptionElement.prototype, "text");
                for (const doc of [document, document.implementation.createHTMLDocument("")]) {
                    const option = doc.createElement("option");
                    const raw = " \talpha\r\n beta\u00a0 \f";
                    let calls = 0;
                    text.set.call(option, {toString() { calls++; return raw; }});
                    check(calls === 1 && option.textContent === raw, "raw child data");
                    const normalized = "alpha beta\u00a0";
                    check(text.get.call(option) === normalized && option.value === normalized, "fallback");
                    option.value = "explicit";
                    const copy = option.cloneNode(true);
                    check(copy.textContent === raw && copy.text === normalized && copy.value === "explicit",
                          "cloned option");
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn option_value_reflection_preserves_text_fallback_and_conversion_errors() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const o = document.createElement('option');
        o.textContent = '  one   two  ';
        if (o.value !== 'one two') return 'fallback';
        o.value = '';
        if (o.value !== '' || o.getAttribute('value') !== '') return 'empty';
        o.value = null;
        if (o.getAttribute('value') !== 'null') return 'null';
        const marker = {};
        try {
            o.value = { toString() { throw marker; } };
            return 'no exception';
        } catch (e) { if (e !== marker) return 'exception'; }
        if (o.value !== 'null') return 'mutation';
        o.removeAttribute('value');
        return o.value === 'one two' ? 'ok' : 'removed';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn option_element_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://option-receiver-brand.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const form = document.createElement("form");
  const select = document.createElement("select");
  const option = document.createElement("option");
  select.append(option);
  form.append(select);
  document.body.append(form);

  const input = document.createElement("input");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, input, select];
  const cases = [
    ["value", "choice", value => value === "choice"],
    ["text", "Choice", value => value === "Choice"],
    ["defaultSelected", true, value => value === true],
    ["disabled", true, value => value === true],
    ["label", "Label", value => value === "Label"],
    ["selected", true, value => value === true]
  ];
  for (const [name, value, check] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLOptionElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    descriptor.set.call(option, value);
    assert(check(descriptor.get.call(option)), `${name} valid receiver`);
    assert(!own(option, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }

  for (const [name, check] of [
    ["form", value => value === form],
    ["index", value => value === 0]
  ]) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLOptionElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(descriptor.set === undefined, `${name} readonly`);
    assert(check(descriptor.get.call(option)), `${name} valid receiver`);
    assert(!own(option, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("option receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn numeric_validity_uses_one_live_value_and_preserves_decimal_alignment() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const input = document.createElement('input');
        input.type = 'number';
        input.defaultValue = '0.1';
        input.step = '0.2';
        input.value = '0.3';
        if (input.validity.stepMismatch) return 'decimal';
        input.min = '0.4';
        if (!input.validity.rangeUnderflow || !input.validity.stepMismatch) return 'base';
        input.step = 'any';
        input.max = '0.6';
        input.value = '0.9';
        if (!input.validity.rangeOverflow || input.validity.stepMismatch) return 'any';
        input.value = '';
        if (input.validity.rangeOverflow || input.validity.rangeUnderflow) return 'empty';
        input.type = 'time';
        input.min = '22:00';
        input.max = '04:00';
        input.value = '12:00';
        if (!input.validity.rangeUnderflow || !input.validity.rangeOverflow) return 'time';
        input.value = '23:00';
        return input.validity.valid ? 'ok' : 'midnight';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_dimensions_follow_image_state_without_erasing_the_stored_size() {
    let mut vm = new_parsed_test_vm(
        "https://image-input-dimension-state.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.createElement('input');
  el.width=18;
  el.height=20;
  for (const type of ['text','IMAGE','checkbox','hidden','image']) {
    el.type=type;
    const image=type.toLowerCase()==='image';
    if (el.width!==(image?18:0) || el.height!==(image?20:0)) return type;
    if (el.getAttribute('width')!=='18' || el.getAttribute('height')!=='20') return 'attributes';
  }
  el.setAttribute('width','2147483648');
  if (el.width!==2147483648) return 'unsigned';
  el.type='text';
  if (el.width!==0) return 'reset';
  return 'ok';
})()
"##,
        )
        .expect("report input dimensions only in the image state");
    assert_eq!(result, "ok");
}

#[test]
fn input_step_state_separates_the_live_editor_value_and_content_step_base() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const number = document.createElement('input');
            number.type = 'number';
            number.defaultValue = '1';
            number.step = '2';
            number.value = '5';
            number.stepUp();
            if (number.value !== '7' || number.defaultValue !== '1') return false;
            number.min = '0';
            number.stepDown();
            if (number.value !== '6') return false;
            number.step = 'any';
            try { number.stepUp(); return false; }
            catch (e) { if (e.name !== 'InvalidStateError') return false; }
            const date = document.createElement('input');
            date.type = 'date';
            date.value = '2024-02-28';
            date.stepUp();
            return date.value === '2024-02-29';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn default_checked_follows_the_attribute_while_checkedness_is_dirty() {
    let mut vm = new_parsed_test_vm("https://checked.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        const input = document.createElement('input');
        input.type = 'checkbox';
        input.setAttributeNS('urn:test', 'x:checked', '');
        if (input.defaultChecked) return 'namespace';
        input.defaultChecked = true;
        if (!input.checked || input.getAttribute('checked') !== '') return 'initial';
        const form = document.createElement('form');
        form.appendChild(input);
        document.body.appendChild(form);
        input.checked = false;
        input.defaultChecked = false;
        input.defaultChecked = true;
        if (!input.defaultChecked || input.checked) return 'dirty';
        form.reset();
        if (!input.checked) return 'reset';
        input.removeAttribute('checked');
        if (input.defaultChecked || input.checked) return 'removed';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_element_accessors_live_on_owner_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://input-accessor-owner-prototypes.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const accessor = (prototype, name, hasSetter) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `HTMLInputElement.${name} descriptor missing`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert((typeof descriptor.set === "function") === hasSetter, `${name} setter`);
    assert(descriptor.enumerable === true, `${name} enumerable`);
    assert(descriptor.configurable === true, `${name} configurable`);
  };
  const names = [
    ["accept", true],
    ["alt", true],
    ["defaultChecked", true],
    ["defaultValue", true],
    ["disabled", true],
    ["dirName", true],
    ["files", true],
    ["formAction", true],
    ["formEnctype", true],
    ["formMethod", true],
    ["formNoValidate", true],
    ["formTarget", true],
    ["height", true],
    ["list", false],
    ["maxLength", true],
    ["max", true],
    ["minLength", true],
    ["min", true],
    ["multiple", true],
    ["pattern", true],
    ["placeholder", true],
    ["popoverTargetElement", true],
    ["popoverTargetAction", true],
    ["readOnly", true],
    ["required", true],
    ["size", true],
    ["src", true],
    ["step", true],
    ["type", true],
    ["valueAsDate", true],
    ["valueAsNumber", true],
    ["value", true],
    ["width", true],
    ["checked", true],
    ["indeterminate", true]
  ];
  for (const [name, hasSetter] of names) {
    accessor(HTMLInputElement.prototype, name, hasSetter);
  }

  const input = document.createElement("input");
  const datalist = document.createElement("datalist");
  datalist.id = "choices";
  document.body.append(input, datalist);
  input.setAttribute("list", "choices");
  for (const [name] of names) {
    assert(!own(input, name), `${name} should not be own before set`);
  }

  input.accept = "image/png";
  input.alt = "preview";
  input.defaultChecked = true;
  input.defaultValue = "seed";
  input.disabled = true;
  input.dirName = "field.dir";
  input.formAction = "/submit";
  input.formEnctype = "multipart/form-data";
  input.formMethod = "post";
  input.formNoValidate = true;
  input.formTarget = "frame";
  input.height = 12;
  input.maxLength = 10;
  input.max = "9";
  input.minLength = 2;
  input.min = "1";
  input.multiple = true;
  input.pattern = "[a-z]+";
  input.placeholder = "hint";
  input.popoverTargetElement = datalist;
  input.popoverTargetAction = "ShOw";
  input.readOnly = true;
  input.required = true;
  input.size = 7;
  input.src = "/button.png";
  input.step = "2";
  input.type = "number";
  input.value = "4";
  input.valueAsNumber = 6.5;
  input.width = 20;
  input.checked = true;
  input.indeterminate = true;

  assert(input.accept === "image/png", "accept");
  assert(input.alt === "preview", "alt");
  assert(input.defaultChecked === true && input.hasAttribute("checked"), "defaultChecked");
  assert(input.defaultValue === "seed", "defaultValue");
  assert(input.disabled === true && input.hasAttribute("disabled"), "disabled");
  assert(input.dirName === "field.dir", "dirName");
  assert(input.files === null, "files on non-file input");
  assert(input.formAction === "https://input-accessor-owner-prototypes.test/submit", "formAction");
  assert(input.formEnctype === "multipart/form-data", "formEnctype");
  assert(input.formMethod === "post", "formMethod");
  assert(input.formNoValidate === true && input.hasAttribute("formnovalidate"), "formNoValidate");
  assert(input.formTarget === "frame", "formTarget");
  assert(input.height === 0 && input.getAttribute("height") === "12", "height");
  assert(input.list === datalist, "list");
  assert(input.maxLength === 10, "maxLength");
  assert(input.max === "9", "max");
  assert(input.minLength === 2, "minLength");
  assert(input.min === "1", "min");
  assert(input.multiple === true && input.hasAttribute("multiple"), "multiple");
  assert(input.pattern === "[a-z]+", "pattern");
  assert(input.placeholder === "hint", "placeholder");
  assert(input.popoverTargetElement === datalist, "popoverTargetElement");
  assert(input.popoverTargetAction === "show", "popoverTargetAction");
  assert(input.readOnly === true && input.hasAttribute("readonly"), "readOnly");
  assert(input.required === true && input.hasAttribute("required"), "required");
  assert(input.size === 7, "size");
  assert(input.src === "https://input-accessor-owner-prototypes.test/button.png", "src");
  assert(input.step === "2", "step");
  assert(input.type === "number", "type number");
  assert(input.value === "6.5", "valueAsNumber writes value");
  assert(input.valueAsNumber === 6.5, "valueAsNumber");
  assert(input.width === 0 && input.getAttribute("width") === "20", "width");
  assert(input.checked === true, "checked");
  assert(input.indeterminate === true, "indeterminate");

  input.type = "date";
  input.valueAsDate = new Date(Date.UTC(2020, 0, 2));
  assert(input.type === "date", "type date");
  assert(input.value === "2020-01-02", "valueAsDate writes value");
  assert(input.valueAsDate instanceof Date, "valueAsDate getter");

  const fileInput = document.createElement("input");
  fileInput.type = "file";
  document.body.append(fileInput);
  assert(!own(fileInput, "files"), "file input files should not be own");
  assert(fileInput.files !== null, "file input files getter");

  for (const [name] of names) {
    assert(!own(input, name), `${name} should not be own after set`);
    assert(delete input[name], `delete ${name}`);
    assert(!own(input, name), `${name} should stay inherited`);
  }
  assert(input.accept === "image/png", "accept after delete");
  assert(input.defaultValue === "seed", "defaultValue after delete");
  assert(input.disabled === true, "disabled after delete");
  assert(input.list === datalist, "list after delete");
  assert(input.popoverTargetElement === datalist, "popoverTargetElement after delete");
  assert(input.popoverTargetAction === "show", "popoverTargetAction after delete");
  assert(input.value === "2020-01-02", "value after delete");
  assert(input.width === 0 && input.getAttribute("width") === "20", "width after delete");
  assert(input.checked === true, "checked after delete");
  assert(input.indeterminate === true, "indeterminate after delete");
  return "ok";
})()
"#,
        )
        .expect("input owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn submitter_validation_override_uses_unqualified_attribute_presence() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const tag of ['button', 'input']) {
            const submitter = document.createElement(tag);
            submitter.type = 'submit';
            submitter.setAttributeNS('urn:test', 'x:formnovalidate', 'true');
            if (submitter.formNoValidate) return tag + ': namespace';
            submitter.setAttribute('formnovalidate', 'false');
            if (!submitter.formNoValidate) return tag + ': present';
            submitter.formNoValidate = 0;
            if (submitter.hasAttribute('formnovalidate') ||
                !submitter.hasAttributeNS('urn:test', 'formnovalidate')) return tag + ': removal';
            submitter.formNoValidate = {};
            if (submitter.getAttribute('formnovalidate') !== '') return tag + ': set';
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn submitter_keywords_distinguish_absent_invalid_and_known_values() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {
        for (const tag of ['input', 'button']) {
            const control = document.createElement(tag);
            if (control.formMethod || control.formEnctype) return tag + ' defaults';
            control.formMethod = 'PUT';
            control.formEnctype = 'text/html';
            if (control.formMethod !== 'get' || control.formEnctype !== 'application/x-www-form-urlencoded')
                return tag + ' invalid';
            control.formMethod = 'DIALOG';
            control.formEnctype = 'TEXT/PLAIN';
            if (control.formMethod !== (tag === 'input' ? 'get' : 'dialog') ||
                control.formEnctype !== 'text/plain' || control.getAttribute('formenctype') !== 'TEXT/PLAIN')
                return tag + ' known';
            control.removeAttribute('formmethod');
            control.removeAttribute('formenctype');
            if (control.formMethod !== '' || control.formEnctype !== '') return tag + ' removed';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_submitter_override_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://input-submit-overrides-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const input = document.createElement("input");
  const button = document.createElement("button");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, button];
  const names = ["formAction", "formEnctype", "formMethod", "formTarget", "formNoValidate"];

  for (const name of names) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    const value = name === "formNoValidate" ? true : `${name}-value`;
    descriptor.set.call(input, value);
    assert(!Object.prototype.hasOwnProperty.call(input, name), `${name} should stay inherited`);
    assert(typeof descriptor.get.call(input) !== "undefined", `${name} direct getter`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("input submitter override receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn input_reflected_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://input-reflected-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const input = document.createElement("input");
  input.type = "image";
  const textarea = document.createElement("textarea");
  const button = document.createElement("button");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, textarea, button];
  const cases = [
    ["accept", "image/png", value => value === "image/png"],
    ["alt", "preview", value => value === "preview"],
    ["disabled", true, value => value === true],
    ["dirName", "field.dir", value => value === "field.dir"],
    ["height", 12, value => value === 12],
    ["maxLength", 10, value => value === 10],
    ["max", "9", value => value === "9"],
    ["minLength", 2, value => value === 2],
    ["min", "1", value => value === "1"],
    ["multiple", true, value => value === true],
    ["pattern", "[a-z]+", value => value === "[a-z]+"],
    ["placeholder", "hint", value => value === "hint"],
    ["popoverTargetElement", null, value => value === null],
    ["popoverTargetAction", "HiDe", value => value === "hide"],
    ["readOnly", true, value => value === true],
    ["required", true, value => value === true],
    ["src", "/button.png", value => typeof value === "string" && value.endsWith("/button.png")],
    ["step", "2", value => value === "2"],
    ["width", 20, value => value === 20]
  ];

  for (const [name, value, check] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    descriptor.set.call(input, value);
    assert(check(descriptor.get.call(input)), `${name} valid receiver`);
    assert(!own(input, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("input reflected receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn simple_control_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://simple-control-owner-prototypes.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const accessor = (prototype, name, hasSetter) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert((typeof descriptor.set === "function") === hasSetter, `${name} setter`);
    assert(descriptor.enumerable === true, `${name} enumerable`);
    assert(descriptor.configurable === true, `${name} configurable`);
  };

  accessor(HTMLFieldSetElement.prototype, "disabled", true);
  accessor(HTMLFieldSetElement.prototype, "type", false);
  accessor(HTMLFieldSetElement.prototype, "elements", false);
  accessor(HTMLDataListElement.prototype, "options", false);
  accessor(HTMLLegendElement.prototype, "form", false);
  accessor(HTMLOutputElement.prototype, "type", false);
  for (const name of ["value", "min", "max", "low", "high", "optimum"]) {
    accessor(HTMLMeterElement.prototype, name, true);
  }
  accessor(HTMLProgressElement.prototype, "value", true);
  accessor(HTMLProgressElement.prototype, "max", true);
  accessor(HTMLProgressElement.prototype, "position", false);

  const form = document.createElement("form");
  const fieldset = document.createElement("fieldset");
  const legend = document.createElement("legend");
  const input = document.createElement("input");
  const datalist = document.createElement("datalist");
  const option = document.createElement("option");
  const output = document.createElement("output");
  const meter = document.createElement("meter");
  const progress = document.createElement("progress");
  fieldset.append(legend, input);
  datalist.append(option);
  form.append(fieldset, datalist, output, meter, progress);
  document.body.append(form);

  const checked = [
    [fieldset, ["disabled", "type", "elements"]],
    [datalist, ["options"]],
    [legend, ["form"]],
    [output, ["type"]],
    [meter, ["value", "min", "max", "low", "high", "optimum"]],
    [progress, ["value", "max", "position"]]
  ];
  for (const [element, names] of checked) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
    }
  }

  fieldset.disabled = true;
  meter.min = 1;
  meter.max = 10;
  meter.low = 2;
  meter.high = 8;
  meter.optimum = 4;
  meter.value = 5;
  progress.max = 10;
  progress.value = 5;

  assert(fieldset.disabled === true && fieldset.hasAttribute("disabled"), "fieldset disabled");
  assert(fieldset.type === "fieldset", "fieldset type");
  assert(fieldset.elements.length === 1 && fieldset.elements[0] === input, "fieldset elements");
  assert(datalist.options.length === 1 && datalist.options[0] === option, "datalist options");
  assert(legend.form === form, "legend form");
  assert(output.type === "output", "output type");
  assert(meter.min === 1 && meter.max === 10 && meter.low === 2, "meter lower values");
  assert(meter.high === 8 && meter.optimum === 4 && meter.value === 5, "meter upper values");
  assert(progress.max === 10 && progress.value === 5 && progress.position === 0.5, "progress values");

  for (const [element, names] of checked) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own after set`);
      assert(delete element[name], `delete ${element.localName}.${name}`);
      assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
    }
  }

  assert(fieldset.disabled === true, "fieldset disabled after delete");
  assert(fieldset.type === "fieldset", "fieldset type after delete");
  assert(fieldset.elements.length === 1, "fieldset elements after delete");
  assert(datalist.options.length === 1, "datalist options after delete");
  assert(legend.form === form, "legend form after delete");
  assert(output.type === "output", "output type after delete");
  assert(meter.value === 5 && meter.min === 1 && meter.max === 10, "meter after delete");
  assert(progress.value === 5 && progress.max === 10 && progress.position === 0.5, "progress after delete");
  return "ok";
})()
"#,
        )
        .expect("simple control owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn simple_control_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://simple-control-receiver-brand.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const form = document.createElement("form");
  const fieldset = document.createElement("fieldset");
  const input = document.createElement("input");
  const meter = document.createElement("meter");
  const progress = document.createElement("progress");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  fieldset.append(input);
  form.append(fieldset, meter, progress);
  document.body.append(form);

  const badReceivers = [{}, text, div, input, document.createElement("button")];
  const assertGetterRejects = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
    }
    return descriptor;
  };
  const assertSetterRejects = (descriptor, name, value) => {
    assert(typeof descriptor.set === "function", `${name} setter`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  };

  const disabled = assertGetterRejects(HTMLFieldSetElement.prototype, "disabled");
  assertSetterRejects(disabled, "disabled", true);
  disabled.set.call(fieldset, true);
  assert(disabled.get.call(fieldset) === true, "fieldset disabled valid receiver");
  assert(!own(fieldset, "disabled"), "fieldset disabled should stay inherited");

  const fieldsetType = assertGetterRejects(HTMLFieldSetElement.prototype, "type");
  assert(fieldsetType.set === undefined, "fieldset type readonly");
  assert(fieldsetType.get.call(fieldset) === "fieldset", "fieldset type valid receiver");

  const elements = assertGetterRejects(HTMLFieldSetElement.prototype, "elements");
  assert(elements.set === undefined, "fieldset elements readonly");
  assert(elements.get.call(fieldset).length === 1, "fieldset elements valid receiver");

  const meterValues = [
    ["min", 1, 1],
    ["max", 10, 10],
    ["low", 2, 2],
    ["high", 8, 8],
    ["optimum", 4, 4],
    ["value", 5, 5]
  ];
  for (const [name, value, expected] of meterValues) {
    const descriptor = assertGetterRejects(HTMLMeterElement.prototype, name);
    assertSetterRejects(descriptor, name, value);
    descriptor.set.call(meter, value);
    assert(descriptor.get.call(meter) === expected, `meter ${name} valid receiver`);
    assert(!own(meter, name), `meter ${name} should stay inherited`);
  }

  const progressValue = assertGetterRejects(HTMLProgressElement.prototype, "value");
  assertSetterRejects(progressValue, "value", 5);
  const progressMax = assertGetterRejects(HTMLProgressElement.prototype, "max");
  assertSetterRejects(progressMax, "max", 10);
  progressMax.set.call(progress, 10);
  progressValue.set.call(progress, 5);
  assert(progressMax.get.call(progress) === 10, "progress max valid receiver");
  assert(progressValue.get.call(progress) === 5, "progress value valid receiver");
  assert(!own(progress, "max") && !own(progress, "value"), "progress writable attrs inherited");

  const position = assertGetterRejects(HTMLProgressElement.prototype, "position");
  assert(position.set === undefined, "progress position readonly");
  assert(position.get.call(progress) === 0.5, "progress position valid receiver");
  assert(!own(progress, "position"), "progress position should stay inherited");

  return "ok";
})()
"#,
        )
        .expect("simple control receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn button_and_textarea_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://button-textarea-owner-prototypes.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const accessor = (prototype, name, hasSetter) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert((typeof descriptor.set === "function") === hasSetter, `${name} setter`);
    assert(descriptor.enumerable === true, `${name} enumerable`);
    assert(descriptor.configurable === true, `${name} configurable`);
  };

  const buttonNames = [
    "disabled",
    "formAction",
    "formEnctype",
    "formMethod",
    "formNoValidate",
    "formTarget",
    "type",
    "commandForElement",
    "popoverTargetElement",
    "popoverTargetAction",
    "interestForElement",
    "value"
  ];
  for (const name of buttonNames) accessor(HTMLButtonElement.prototype, name, true);

  const textareaSetters = [
    "disabled",
    "dirName",
    "maxLength",
    "minLength",
    "required",
    "cols",
    "rows",
    "wrap",
    "placeholder",
    "readOnly",
    "defaultValue",
    "value"
  ];
  for (const name of textareaSetters) accessor(HTMLTextAreaElement.prototype, name, true);
  accessor(HTMLTextAreaElement.prototype, "textLength", false);
  accessor(HTMLTextAreaElement.prototype, "type", false);

  const form = document.createElement("form");
  const button = document.createElement("button");
  const target = document.createElement("div");
  const textarea = document.createElement("textarea");
  assert(!("required" in button), "button required should not be an IDL property");
  assert(!Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, "required"),
         "HTMLButtonElement.required descriptor should be absent");
  button.setAttribute("required", false);
  assert(button.getAttribute("required") === "false", "button required=false attribute text");
  button.setAttribute("required", true);
  assert(button.getAttribute("required") === "true", "button required=true attribute text");
  target.id = "target";
  form.append(button, textarea);
  document.body.append(target, form);

  const checked = [
    [button, buttonNames],
    [textarea, [...textareaSetters, "textLength", "type"]]
  ];
  for (const [element, names] of checked) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
    }
  }

  button.disabled = true;
  button.formAction = "/submit";
  button.formEnctype = "text/plain";
  button.formMethod = "post";
  button.formNoValidate = true;
  button.formTarget = "_blank";
  button.type = "reset";
  button.commandForElement = target;
  button.popoverTargetElement = target;
  button.popoverTargetAction = "show";
  button.interestForElement = target;
  button.value = "go";

  textarea.disabled = true;
  textarea.dirName = "comment.dir";
  textarea.maxLength = 12;
  textarea.minLength = 2;
  textarea.required = true;
  textarea.cols = 40;
  textarea.rows = 6;
  textarea.wrap = "hard";
  textarea.placeholder = "hint";
  textarea.readOnly = true;
  textarea.defaultValue = "default";
  textarea.value = "hello";

  assert(button.disabled === true && button.hasAttribute("disabled"), "button disabled");
  assert(button.formAction === new URL("/submit", document.URL).href, "button formAction");
  assert(button.formEnctype === "text/plain", "button formEnctype");
  assert(button.formMethod === "post", "button formMethod");
  assert(button.formNoValidate === true, "button formNoValidate");
  assert(button.formTarget === "_blank", "button formTarget");
  assert(button.type === "reset", "button type");
  assert(button.commandForElement === target, "button commandForElement");
  assert(button.popoverTargetElement === target, "button popoverTargetElement");
  assert(button.popoverTargetAction === "show", "button popoverTargetAction");
  assert(button.interestForElement === target, "button interestForElement");
  assert(!("required" in button), "button required should remain absent");
  assert(button.getAttribute("required") === "true", "button required attribute stays textual");
  assert(button.value === "go", "button value");

  assert(textarea.disabled === true, "textarea disabled");
  assert(textarea.dirName === "comment.dir", "textarea dirName");
  assert(textarea.maxLength === 12 && textarea.minLength === 2, "textarea length limits");
  assert(textarea.required === true, "textarea required");
  assert(textarea.cols === 40 && textarea.rows === 6, "textarea dimensions");
  assert(textarea.wrap === "hard", "textarea wrap");
  assert(textarea.placeholder === "hint", "textarea placeholder");
  assert(textarea.readOnly === true, "textarea readOnly");
  assert(textarea.defaultValue === "default", "textarea defaultValue");
  assert(textarea.value === "hello" && textarea.textLength === 5, "textarea value");
  assert(textarea.type === "textarea", "textarea type");

  for (const [element, names] of checked) {
    for (const name of names) {
      assert(!own(element, name), `${element.localName}.${name} should not be own after set`);
      assert(delete element[name], `delete ${element.localName}.${name}`);
      assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
    }
  }

  assert(button.commandForElement === target, "button commandForElement after delete");
  assert(button.popoverTargetElement === target, "button popoverTargetElement after delete");
  assert(button.popoverTargetAction === "show", "button popoverTargetAction after delete");
  assert(button.interestForElement === target, "button interestForElement after delete");
  assert(textarea.value === "hello" && textarea.textLength === 5, "textarea after delete");
  return "ok";
})()
"#,
        )
        .expect("button/textarea owner prototype accessors should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn input_popover_target_tracks_explicit_references_and_content_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://input-popover-target.test/",
        r#"<!doctype html><input id="control" popovertarget="panel"><div id="panel" popover></div>"#,
    );
    let result = vm.eval(r#"
(() => {
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  const input = document.getElementById("control");
  const panel = document.getElementById("panel");
  const explicit = document.createElement("div");
  check(input.popoverTargetElement === panel, "content attribute lookup");
  input.popoverTargetElement = explicit;
  check(input.getAttribute("popovertarget") === "", "explicit target writes an empty string");
  check(input.popoverTargetElement === null, "target outside the tree");
  document.body.append(explicit);
  check(input.popoverTargetElement === explicit, "explicit target enters the tree");
  let error;
  try { input.popoverTargetElement = document.createTextNode("x"); } catch (e) { error = e; }
  check(error instanceof TypeError && input.popoverTargetElement === explicit, "conversion before mutation");
  input.setAttribute("popovertarget", "");
  check(input.popoverTargetElement === null, "same-value write clears the explicit reference");
  input.setAttribute("popovertarget", "panel");
  check(input.popoverTargetElement === panel, "back to ID lookup");
  input.popoverTargetElement = null;
  check(!input.hasAttribute("popovertarget") && input.popoverTargetElement === null, "null removes attribute");
  for (const control of [input, document.createElement("button")]) {
    for (const value of [null, undefined, "ShOw", "HiDe", "unknown", "\ud83d\udcda", "\ud800"]) {
      control.popoverTargetAction = value;
      check(control.getAttribute("popovertargetaction") === String(value), "preserve DOMString");
      const expected = value === "ShOw" ? "show" : value === "HiDe" ? "hide" : "toggle";
      check(control.popoverTargetAction === expected, "canonical action");
    }
  }
  return "ok";
})()
"#).expect("input popover attributes should follow reflected element and action semantics");
    assert_eq!(result, "ok");
}

#[test]
fn input_popover_target_reflection_is_independent_of_activation_type() {
    let mut vm = new_parsed_test_vm(
        "https://input-popover-click.test/",
        "<!doctype html><input><div popover></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.querySelector("input");
  const panel = document.querySelector("[popover]");
  input.popoverTargetElement = panel;
  for (const type of ["text", "button", "reset", "submit", "image", "number"]) {
    input.type = type;
    if (input.popoverTargetElement !== panel) return "lost target: " + type;
    input.popoverTargetAction = "ShOw";
    input.click();
    const invokes = !["text", "number"].includes(type);
    if (panel.matches(":popover-open") !== invokes) return "show: " + type;
    input.popoverTargetAction = "hide";
    input.click();
    if (panel.matches(":popover-open")) return "hide: " + type;
  }
  return "ok";
})()
"#,
        )
        .expect("only button-like input types can invoke a reflected popover target");
    assert_eq!(result, "ok");
}

#[test]
fn button_element_reflections_track_content_attribute_mutations() {
    let mut vm = new_parsed_test_vm(
        "https://button-element-reflection.test/",
        r#"<!doctype html><button id="button" popovertarget="target"></button><div id="target"></div>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const button = document.getElementById("button");
  const target = document.getElementById("target");

  assert(button.popoverTargetElement === target, "content attribute target");
  button.popoverTargetElement = null;
  assert(!button.hasAttribute("popovertarget"), "null removes content attribute");
  assert(button.popoverTargetElement === null, "null clears explicit target");

  for (const [property, attribute] of [
    ["commandForElement", "commandfor"],
    ["interestForElement", "interestfor"],
    ["popoverTargetElement", "popovertarget"]
  ]) {
    button[property] = target;
    assert(button.getAttribute(attribute) === "", `${property} writes empty content attribute`);
    assert(button[property] === target, `${property} retains explicit target`);

    button.setAttribute(attribute, "missing");
    assert(button[property] === null, `${attribute} mutation clears explicit target`);

    button[property] = target;
    button.setAttribute(attribute, "");
    assert(button[property] === null, `${attribute} same-value mutation clears explicit target`);

    button.setAttribute(attribute, "target");
    assert(button[property] === target, `${property} falls back to ID lookup`);

    let threw = false;
    try {
      button[property] = {};
    } catch (error) {
      threw = error instanceof TypeError;
    }
    assert(threw, `${property} rejects non-Element values`);
    assert(button.getAttribute(attribute) === "target", `${property} conversion precedes mutation`);

    button.removeAttribute(attribute);
    assert(button[property] === null, `${attribute} removal clears target`);
  }
  return "ok";
})()
"#,
        )
        .expect("button element reflections should remain synchronized with their attributes");

    assert_eq!(result, "ok");
}

#[test]
fn button_submitter_override_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://button-submit-overrides-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };
  const input = document.createElement("input");
  const button = document.createElement("button");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, input];
  const names = ["formAction", "formEnctype", "formMethod", "formTarget", "formNoValidate"];

  for (const name of names) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    const value = name === "formNoValidate" ? true : `${name}-value`;
    descriptor.set.call(button, value);
    assert(!Object.prototype.hasOwnProperty.call(button, name), `${name} should stay inherited`);
    assert(typeof descriptor.get.call(button) !== "undefined", `${name} direct getter`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("button submitter override receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn button_reflected_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://button-reflected-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const input = document.createElement("input");
  const button = document.createElement("button");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, input];
  const cases = [
    ["disabled", true, value => value === true],
    ["popoverTargetElement", null, value => value === null],
    ["popoverTargetAction", "HiDe", value => value === "hide"],
    ["commandForElement", null, value => value === null],
    ["interestForElement", null, value => value === null],
    ["type", "reset", value => value === "reset"],
    ["value", "go", value => value === "go"]
  ];

  for (const [name, value, check] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    descriptor.set.call(button, value);
    assert(check(descriptor.get.call(button)), `${name} valid receiver`);
    assert(!own(button, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("button reflected receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn type_and_pattern_mismatch_read_the_current_input_value() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        const control = document.createElement('input');
        control.type = 'email';
        control.multiple = true;
        control.pattern = '.+@example[.]test';
        control.value = 'a@example.test, b@other.test';
        if (control.validity.typeMismatch || !control.validity.patternMismatch) return 'pattern';
        control.value = 'a@example.test, b@example.test';
        if (!control.validity.valid) return 'match';
        control.multiple = false;
        if (!control.validity.typeMismatch) return 'single';
        control.type = 'url';
        control.removeAttribute('pattern');
        control.value = 'relative';
        if (!control.validity.typeMismatch) return 'url';
        control.value = '';
        return control.validity.valid ? 'ok' : 'empty';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn text_controls_read_current_string_attributes_without_stale_defaults() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const tag of ['input', 'textarea']) {
            const node = document.createElement(tag);
            for (const [member, name] of [['dirName','dirname'], ['placeholder','placeholder']]) {
                if (node[member] !== '') return tag + member + ' default';
                node.setAttribute(name, ' A 🔷 ');
                if (node[member] !== ' A 🔷 ') return tag + member + ' content';
                node[member] = 'second';
                if (node.getAttribute(name) !== 'second') return tag + member + ' write';
                node.removeAttribute(name);
                if (node[member] !== '') return tag + member + ' removal';
            }
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn textarea_reflected_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://textarea-reflected-brand.test/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  const own = (object, name) => Object.prototype.hasOwnProperty.call(object, name);
  const throwsTypeError = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  };

  const textarea = document.createElement("textarea");
  const input = document.createElement("input");
  const button = document.createElement("button");
  const div = document.createElement("div");
  const text = document.createTextNode("x");
  const badReceivers = [{}, text, div, input, button];
  const cases = [
    ["disabled", true, value => value === true],
    ["required", true, value => value === true],
    ["readOnly", true, value => value === true],
    ["dirName", "posted", value => value === "posted"],
    ["maxLength", 12, value => value === 12],
    ["minLength", 2, value => value === 2],
    ["cols", 12, value => value === 12],
    ["rows", 4, value => value === 4],
    ["wrap", "hard", value => value === "hard"],
    ["placeholder", "enter text", value => value === "enter text"],
    ["defaultValue", "seed", value => value === "seed"],
    ["value", "body", value => value === "body"]
  ];

  for (const [name, value, check] of cases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(typeof descriptor.set === "function", `${name} setter`);
    descriptor.set.call(textarea, value);
    assert(check(descriptor.get.call(textarea)), `${name} valid receiver`);
    assert(!own(textarea, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
      assert(throwsTypeError(() => descriptor.set.call(receiver, value)), `${name} setter receiver`);
    }
  }

  const readonlyCases = [
    ["textLength", value => value === 4],
    ["type", value => value === "textarea"]
  ];
  for (const [name, check] of readonlyCases) {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, name);
    assert(!!descriptor, `${name} descriptor`);
    assert(typeof descriptor.get === "function", `${name} getter`);
    assert(descriptor.set === undefined, `${name} readonly`);
    assert(check(descriptor.get.call(textarea)), `${name} valid receiver`);
    assert(!own(textarea, name), `${name} should stay inherited`);
    for (const receiver of badReceivers) {
      assert(throwsTypeError(() => descriptor.get.call(receiver)), `${name} getter receiver`);
    }
  }
  return "ok";
})()
"#,
        )
        .expect("textarea reflected receiver brand checks should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn object_param_and_data_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://example.com/base/page.html",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };
              const readonlyAccessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${prototype.constructor.name}.${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(descriptor.set === undefined, `${name} setter absent`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };
              const absent = (prototype, name) => {
                assert(
                  Object.getOwnPropertyDescriptor(prototype, name) === undefined,
                  `${prototype.constructor.name}.${name} should be absent`
                );
              };

              const object = document.createElement("object");
              const param = document.createElement("param");
              const data = document.createElement("data");
              const div = document.createElement("div");
              document.body.append(object, param, data, div);

              for (const name of [
                "data",
                "type",
                "archive",
                "code",
                "codeBase",
                "codeType",
                "declare",
                "standby"
              ]) {
                accessor(HTMLObjectElement.prototype, name);
                absent(HTMLElement.prototype, name);
                assert(!own(object, name), `object.${name} should not be own`);
                assert(!(name in div), `div.${name} should be absent`);
              }
              for (const name of ["contentDocument", "contentWindow"]) {
                readonlyAccessor(HTMLObjectElement.prototype, name);
                absent(HTMLElement.prototype, name);
                assert(!own(object, name), `object.${name} should not be own`);
                assert(!(name in div), `div.${name} should be absent`);
              }
              for (const name of ["value", "type", "valueType"]) {
                accessor(HTMLParamElement.prototype, name);
                absent(HTMLElement.prototype, name);
                assert(!own(param, name), `param.${name} should not be own`);
                assert(!(name in div), `div.${name} should be absent`);
              }
              accessor(HTMLDataElement.prototype, "value");
              absent(HTMLElement.prototype, "value");
              assert(!own(data, "value"), "data.value should not be own");

              object.data = "https://assets.example/plugin.bin";
              object.type = "application/x-test";
              object.archive = "archive.jar";
              object.code = "Applet";
              object.codeBase = "https://assets.example/classes/";
              object.codeType = "application/java";
              object.declare = true;
              object.standby = "Loading";
              assert(object.data === "https://assets.example/plugin.bin", "object data");
              assert(object.type === "application/x-test", "object type");
              assert(object.archive === "archive.jar", "object archive");
              assert(object.code === "Applet", "object code");
              assert(object.codeBase === "https://assets.example/classes/", "object codeBase");
              assert(object.codeType === "application/java", "object codeType");
              assert(object.declare === true, "object declare");
              assert(object.hasAttribute("declare"), "object declare attr");
              assert(object.standby === "Loading", "object standby");

              param.value = "param-value";
              param.type = "text/plain";
              param.valueType = "data";
              assert(param.value === "param-value", "param value");
              assert(param.type === "text/plain", "param type");
              assert(param.valueType === "data", "param valueType");

              data.value = "data-value";
              assert(data.value === "data-value", "data value");

              for (const [element, names] of [
                [object, ["data", "type", "archive", "code", "codeBase", "codeType", "declare", "standby"]],
                [param, ["value", "type", "valueType"]],
                [data, ["value"]]
              ]) {
                for (const name of names) {
                  assert(delete element[name], `delete ${element.localName}.${name}`);
                  assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
                }
              }
              assert(object.data === "https://assets.example/plugin.bin", "object data after delete");
              assert(object.declare === true, "object declare after delete");
              assert(param.valueType === "data", "param valueType after delete");
              assert(data.value === "data-value", "data value after delete");
              return "ok";
            })()
            "#,
        )
        .expect("object/param/data owner prototype accessor probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn select_type_is_readonly_and_follows_the_native_multiple_state() {
    let mut vm = new_parsed_test_vm(
        "https://select-type-live-mode.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el = document.createElement('select');
  const d = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'type');
  if (!d || d.set || !d.enumerable || el.type !== 'select-one') return 'default';
  el.multiple = true;
  document.body.append(el);
  Object.defineProperty(el,'multiple',{value:false});
  if (el.type !== 'select-multiple') return 'multiple';
  document.implementation.createHTMLDocument().adoptNode(el);
  el.removeAttribute('multiple');
  if (el.type !== 'select-one') return 'adopted';
  el.setAttribute('multiple','false');
  if (el.type !== 'select-multiple') return 'boolean';
  try { d.get.call(document.createElement('input')); return 'brand'; }
  catch (e) { if (!(e instanceof TypeError)) throw e; }
  return 'ok';
})()
"##,
        )
        .expect("derive the select type from its multiple state");
    assert_eq!(result, "ok");
}

#[test]
fn multiple_select_selectedness_tracks_flags_and_the_current_owner() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {
        const list = document.createElement('select');
        list.multiple = true;
        list.innerHTML = '<option selected>a</option><optgroup disabled><option selected>b</option></optgroup><option>c</option>';
        const [a,b,c] = list.options;
        if (!a.selected || !b.selected || c.selected || list.selectedOptions.length !== 2) return 'initial';
        a.selected = false;
        c.selected = true;
        if (a.selected || !b.selected || !c.selected) return 'update';
        const single = document.createElement('select');
        single.append(a);
        if (!a.selected || single.selectedIndex !== 0) return 'fallback';
        return list.selectedOptions.length === 2 ? 'ok' : 'owner';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn select_option_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-select-option-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["select", "multiple", "multiple", "", "", false, true], ["select", "size", "size", "12", "7", 0, 7], ["option", "selected", "defaultSelected", "", "", false, true], ["option", "disabled", "disabled", "", "", false, true]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn control_length_limits_ignore_foreign_attributes_before_and_after_reflection() {
    let mut vm = new_storage_html_test_vm("https://control-length-reflection.test/");
    let result = vm.eval(r##"
        (() => {
            for (const tag of ['input', 'textarea']) {
                const el = document.createElement(tag);
                const ns = 'urn:other';
                for (const [member, name] of [['minLength', 'minlength'], ['maxLength', 'maxlength']]) {
                    el.setAttributeNS(ns, name, '7');
                    if (el[member] !== -1) return member + ' foreign';
                    el[member] = 4;
                    if (el.getAttributeNS(ns, name) !== '7' || el.getAttributeNS(null, name) !== '4')
                        return member + ' collision';
                    if (el[member] !== 4) return member + ' native';
                    el.removeAttributeNS(null, name);
                    if (el[member] !== -1) return member + ' removal';
                }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn cleared_select_recovers_only_on_dropdown_state_changes() {
    let mut vm = new_storage_html_test_vm("https://select-empty-resize.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const clear of ['index', 'value']) {
              const s = document.createElement('select');
              s.innerHTML = '<option disabled>a</option><option>b</option><option>c</option>';
              document.body.append(s);
              function empty() {
                if (clear === 'index') s.selectedIndex = -1;
                else s.value = 'missing';
              }
              s.size = 3;
              empty();
              s.setAttributeNS('urn:test', 't:size', '1');
              s.title = 'unrelated';
              if (s.selectedIndex !== -1) return 'unrelated';
              s.size = 1;
              if (s.selectedIndex !== 1 || s.value !== 'b') return 'size';
              s.size = 2;
              empty();
              s.removeAttribute('size');
              if (s.selectedIndex !== 1) return 'remove size';
              s.multiple = true;
              empty();
              s.size = 1;
              if (s.selectedIndex !== -1) return 'multiple';
              s.multiple = false;
              if (s.selectedIndex !== 1) return 'single';
              s.selectedIndex = 2;
              s.size = 3;
              s.size = 1;
              if (s.value !== 'c') return 'existing';
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn button_activation_reads_the_current_unqualified_command_token() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const b = document.createElement('button');
        const target = document.createElement('div');
        target.id = 'command-receiver';
        document.body.appendChild(target);
        document.body.appendChild(b);
        b.setAttribute('commandfor', target.id);
        const seen = [];
        target.addEventListener('command', e => seen.push(e.command));
        b.setAttributeNS('urn:test', 'n:command', '--foreign');
        if (b.command !== '') return 'foreign';
        b.click();
        b.command = 'SHOW-POPOVER';
        if (b.command !== 'show-popover') return 'built-in';
        b.setAttribute('command', '--CaseSensitive');
        b.click();
        b.command = 'unknown';
        b.click();
        return b.command === '' && seen.join() === '--CaseSensitive' ? 'ok' : seen.join();
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn custom_command_consumes_button_activation_before_popover_fallback() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const button = document.body.appendChild(document.createElement('button'));
            const target = document.body.appendChild(document.createElement('div'));
            const fallback = document.body.appendChild(document.createElement('div'));
            fallback.id = 'fallback';
            fallback.setAttribute('popover', 'manual');
            button.setAttribute('popovertarget', fallback.id);
            button.setAttribute('command', '--inspect');
            target.id = 'command-target';
            const calls = [];
            target.addEventListener('command', e => calls.push([e.command, e.source === button]));
            button.setAttribute('commandfor', target.id);
            button.click();
            if (fallback.matches(':popover-open')) return 'uncanceled command';
            button.commandForElement = target;
            target.addEventListener('command', e => e.preventDefault(), {once: true});
            button.click();
            if (fallback.matches(':popover-open')) return 'canceled command';
            button.commandForElement = null;
            button.click();
            return fallback.matches(':popover-open') &&
                JSON.stringify(calls) === '[["--inspect",true],["--inspect",true]]';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn autocomplete_prefixes_are_validated_before_joining_canonical_tokens() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        for (const tag of ['input', 'textarea', 'select']) {
            const control = document.createElement(tag);
            for (const [raw, normalized] of [
                [' SECTION-Ship\tShipping\fWork \n EMAIL ', 'section-ship shipping work email'],
                ['SECTION-a billing TEL', 'section-a billing tel'],
                ['work shipping email', ''], ['home name', ''], ['section-a section-b tel', ''],
                ['name\vemail', ''], ['work email extra', ''], [' mobile Tel ', 'mobile tel']
            ]) {
                control.setAttribute('autocomplete', raw);
                if (control.autocomplete !== normalized) return tag + ':' + raw;
            }
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn autocomplete_canonicalization_tracks_the_current_input_type() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const input = document.createElement('input');
            input.autocomplete = 'ON';
            if (input.autocomplete !== 'on') return false;
            input.type = 'HIDDEN';
            if (input.autocomplete !== '') return false;
            input.autocomplete = '  Shipping  EMAIL ';
            if (input.autocomplete !== 'shipping email') return false;
            input.type = 'text';
            input.autocomplete = 'OFF';
            if (input.autocomplete !== 'off') return false;
            const area = document.createElement('textarea');
            area.autocomplete = 'BILLING postal-code';
            return area.autocomplete === 'billing postal-code';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn action_and_form_action_share_url_resolution_and_empty_defaults() {
    let mut vm = new_parsed_test_vm("https://web-api.test/", "<!doctype html><body>");
    let result = vm.eval(r##"
        (() => {
            const base = document.createElement('base');
            base.href = 'https://web-api.test/assets/';
            document.head.appendChild(base);
            for (const [tag, prop] of [['form', 'action'], ['input', 'formAction'], ['button', 'formAction']]) {
                const el = document.createElement(tag);
                const name = prop.toLowerCase();
                document.body.appendChild(el);
                if (el[prop] !== document.URL) return false;
                el.setAttribute(name, '');
                if (el[prop] !== document.URL) return false;
                el.setAttribute(name, 'send?a=1');
                if (el[prop] !== 'https://web-api.test/assets/send?a=1') return false;
                el.removeAttribute(name);
                if (el[prop] !== document.URL) return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn form_target_reflection_preserves_conversion_receiver_and_attribute_name() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            for (const [tag, prop] of [['form', 'target'], ['input', 'formTarget'], ['button', 'formTarget']]) {
                const el = document.createElement(tag);
                const name = prop.toLowerCase();
                const descriptor = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), prop);
                el.setAttributeNS('urn:other', 'n:' + name, 'other');
                if (el[prop] !== '') return false;
                el[prop] = null;
                if (el.getAttribute(name) !== 'null') return false;
                let count = 0;
                const target = {toString() { count++; return 'review'; }};
                el[prop] = target;
                if (el[prop] !== 'review' || count !== 1) return false;
                try {
                    descriptor.set.call(document.createElement('span'), target);
                    return false;
                } catch (e) {
                    if (!(e instanceof TypeError) || count !== 1) return false;
                }
                el.removeAttribute(name);
                if (el[prop] !== '') return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}
