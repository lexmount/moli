use super::*;

#[test]
fn svg_numbers_reject_nonfinite_values_without_mutating_the_list() {
    let mut vm = new_parsed_test_vm(
        "https://svg-number-validation.test/",
        "<!doctype html><html><body><iframe></iframe></body></html>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const ns = 'http://www.w3.org/2000/svg';
      const child = document.querySelector('iframe').contentWindow;
      const check = (ok, label) => { if (!ok) throw Error(label); };
      const error = f => { try { f(); } catch (e) { return e; } };
      for (const realm of [window, child]) {
        const text = realm.document.createElementNS(ns, 'text');
        text.setAttribute('rotate', '10 20');
        const list = text.rotate.baseVal;
        const number = list.getItem(0);
        const setter = Object.getOwnPropertyDescriptor(realm.SVGNumber.prototype, 'value').set;
        for (const invalid of [NaN, Infinity, -Infinity, Symbol(), 1n]) {
          check(error(() => { number.value = invalid; }) instanceof realm.TypeError, 'invalid numeric value');
          check(number.value === 10 && list.getItem(1).value === 20, 'atomic numeric state');
          check(text.getAttribute('rotate') === '10 20', 'atomic owner attribute');
        }
        let conversions = 0;
        const value = { valueOf() { conversions++; return 30; } };
        for (const receiver of [{}, Object.create(number), new Proxy(number, {})]) {
          check(error(() => setter.call(receiver, value)) instanceof realm.TypeError, 'invalid numeric receiver');
        }
        check(conversions === 0, 'receiver validation precedes numeric conversion');
        number.value = value;
        check(conversions === 1 && number.value === 30, 'valid numeric conversion');
        check(text.getAttribute('rotate') === '30 20' && list.getItem(1).value === 20, 'valid owner reflection');
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn svg_number_list_detaches_items_on_attribute_replacement() {
    let mut vm = new_storage_test_vm("https://retained-svg-numbers.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const owner = document.createElementNS('http://www.w3.org/2000/svg', 'text');
    owner.setAttribute('rotate', '1 2');
    const list = owner.rotate.baseVal;
    const first = list.getItem(0);
    const second = list.getItem(1);

    owner.setAttributeNS(null, 'rotate', '3 4');
    if (first.value !== 1 || second.value !== 2) return false;
    first.value = 9;
    if (owner.getAttribute('rotate') !== '3 4') return false;
    const current = list.getItem(0);
    if (current.value !== 3 || list.getItem(1).value !== 4) return false;

    current.value = 5;
    if (owner.getAttribute('rotate') !== '5 4') return false;
    current.value = 8;
    if (owner.getAttribute('rotate') !== '8 4') return false;
    owner.removeAttribute('rotate');
    owner.setAttribute('rotate', '8 4');
    current.value = 7;

    return owner.getAttribute('rotate') === '8 4' && list.getItem(0).value === 8;
})()
"#,
        )
        .expect("old SVG numbers should detach before they can write back to the attribute");
    assert_eq!(result, "true");
}
