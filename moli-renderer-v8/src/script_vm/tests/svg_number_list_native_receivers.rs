use super::*;

#[test]
fn replaced_svg_text_rotation_numbers_detach_in_a_windowless_document() {
    let mut vm = new_parsed_test_vm(
        "https://svg-rotate-retired-item.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ns = 'http://www.w3.org/2000/svg';
  const doc = document.implementation.createDocument(ns, 'svg');
  const text = doc.createElementNS(ns, 'text');
  doc.documentElement.append(text);
  text.setAttribute('rotate', '10 20');
  const list = text.rotate.baseVal;
  const old = list.getItem(0);
  text.setAttribute('rotate', '30 40');
  const current = list.getItem(0);
  old.value = 50;
  return [old !== current, old.value, current.value, text.getAttribute('rotate')].join('|');
})()
"#,
        )
        .expect("detach old rotation numbers after replacing the SVG text attribute");
    assert_eq!(result, "true|50|30|30 40");
}

#[test]
fn svg_number_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-number-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const list = createSvg('text').rotate.baseVal; const item = svg.createSVGNumber();
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGNumberList", "length", "get", list, [], [poison]],
            ["SVGNumberList", "numberOfItems", "get", list, [], [poison]],
            ["SVGNumberList", "clear", "method", list, [], [poison]],
            ["SVGNumberList", "appendItem", "method", list, [item], [poison]],
        ];
        for (const realm of [window, other]) {
            for (const [interfaceName, name, kind, value, validArgs, invalidArgs] of cases) {
                const prototype = realm[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                const operation = kind === 'method' ? prototype[name] : descriptor && descriptor[kind];
                if (typeof operation !== 'function')
                    throw new Error(interfaceName + '.' + name + ': missing prototype member');
                const result = Reflect.apply(operation, value, validArgs);
                if (kind === 'get' && result === undefined)
                    throw new Error(interfaceName + '.' + name + ': genuine receiver lost native state');
                const author = new Proxy(value, {
                    get() { traps++; throw new Error('unexpected receiver get'); },
                    getPrototypeOf() { traps++; throw new Error('unexpected receiver prototype'); }
                });
                const revoked = Proxy.revocable(value, {}); revoked.revoke();
                for (const receiver of [null, undefined, {}, Object.create(value),
                                        Object.create(prototype), author, revoked.proxy]) {
                    let error;
                    try { Reflect.apply(operation, receiver, invalidArgs); }
                    catch (caught) { error = caught; }
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                        throw new Error(interfaceName + '.' + name + ': expected callee TypeError');
                }
            }
        }
        if (conversions !== 0 || traps !== 0)
            throw new Error('receiver validation ran author code before rejection');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn removed_svg_text_rotation_numbers_stay_detached_after_regrowth() {
    let mut vm = new_parsed_test_vm(
        "https://svg-rotate-retired-item.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ns = 'http://www.w3.org/2000/svg';
  const doc = document.implementation.createDocument(ns, 'svg');
  const text = doc.createElementNS(ns, 'text');
  doc.documentElement.append(text);
  text.setAttribute('rotate', '10 20');
  const list = text.rotate.baseVal;
  const old = list.getItem(0);
  text.removeAttribute('rotate');
  text.setAttribute('rotate', '30 40');
  const current = list.getItem(0);
  old.value = 50;
  return [old !== current, old.value, current.value, text.getAttribute('rotate')].join('|');
})()
"#,
        )
        .expect("detach old rotation numbers after removing and restoring the SVG text attribute");
    assert_eq!(result, "true|50|30|30 40");
}
