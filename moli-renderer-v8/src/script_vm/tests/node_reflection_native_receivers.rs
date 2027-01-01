use super::*;

#[test]
fn node_reflection_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://node-reflection-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const node = document.createTextNode('hello');
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["Node", "nodeType", "get", node, [], [poison]],
            ["Node", "nodeName", "get", node, [], [poison]],
            ["Node", "nodeValue", "get", node, [], [poison]],
            ["Node", "parentNode", "get", node, [], [poison]],
            ["Node", "firstChild", "get", node, [], [poison]],
            ["Node", "lastChild", "get", node, [], [poison]],
            ["Node", "childNodes", "get", node, [], [poison]],
            ["Node", "textContent", "get", node, [], [poison]],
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
fn table_structural_methods_are_enumerable_on_their_declaring_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://table-structural-method-descriptors.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const proto = HTMLTableElement.prototype;
  const keys = Object.keys(proto);
  for (const name of ['createCaption', 'deleteCaption', 'createTHead', 'deleteTHead',
                      'createTFoot', 'deleteTFoot', 'createTBody', 'insertRow', 'deleteRow']) {
    const d = Object.getOwnPropertyDescriptor(proto, name);
    if (!keys.includes(name) || !d.configurable || !d.writable) return name;
    if (d.value.length !== (name === 'deleteRow' ? 1 : 0)) return 'length ' + name;
  }
  const table = document.createElement('table');
  const row = proto.insertRow.call(table);
  if (row !== table.rows[0] || row.parentNode !== table.tBodies[0]) return 'row';
  proto.deleteRow.call(table, 0);
  return table.rows.length === 0 ? 'ok' : 'delete';
})()
"##,
        )
        .expect("enumerate structural methods on the table prototype");
    assert_eq!(result, "ok");
}

#[test]
fn table_legacy_string_reflections_observe_attribute_changes_and_null() {
    let mut vm = new_storage_html_test_vm("https://table-string-reflectors.test/");
    let result = vm.eval(r##"
        (() => {
            const table = document.createElement('table');
            for (const name of ['frame', 'rules', 'summary', 'cellSpacing', 'cellPadding']) {
              const descriptor = Object.getOwnPropertyDescriptor(HTMLTableElement.prototype, name);
              if (!descriptor?.enumerable || table[name] !== '') return name + ' missing';
              table[name] = 'AbC';
              if (table.getAttribute(name.toLowerCase()) !== 'AbC') return name + ' write';
              table.setAttribute(name, 'changed');
              if (table[name] !== 'changed') return name + ' read';
              table[name] = null;
              if (table.getAttribute(name) !== (name.startsWith('cell') ? '' : 'null')) return name + ' null';
              table.removeAttribute(name);
              if (table[name] !== '') return name + ' removal';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_node_and_svg_members_validate_before_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://node-svg-receivers.test/");
    vm.eval(
        r#"
        globalThis.owner = document.createElement('div');
        globalThis.text = document.createElementNS('http://www.w3.org/2000/svg', 'text');
        text.setAttribute('x', '2 5');
        globalThis.lengths = text.x.baseVal;
        text.setAttribute('transform', 'translate(1 2)');
        globalThis.transform = text.transform.baseVal.getItem(0);
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const ownerProto = Object.getPrototypeOf(owner);
                const lengthsProto = Object.getPrototypeOf(lengths);
                const transformProto = Object.getPrototypeOf(transform);
                const child = document.createTextNode('value');
                if (ownerProto.appendChild.call(owner, child) !== child || child.parentNode !== owner ||
                    !ownerProto.hasChildNodes.call(owner) || Reflect.get(ownerProto, 'textContent', owner) !== 'value') return false;
                if (ownerProto.removeChild.call(owner, child) !== child || owner.hasChildNodes()) return false;
                transformProto.setTranslate.call(transform, 12, 34);
                if (transform.matrix.e !== 12 || transform.matrix.f !== 34 ||
                    !text.getAttribute('transform').includes('12')) return false;
                Reflect.get(transformProto, 'matrix', transform).e = 56;
                if (transform.matrix.e !== 56 || !text.getAttribute('transform').includes('56')) return false;
                if (Reflect.get(lengthsProto, 'length', lengths) !== 2 || lengthsProto.getItem.call(lengths, 1) !== lengths.getItem(1)) return false;
                text.setAttribute('x', '7 8 9');
                if (lengthsProto.removeItem.call(lengths, 1).value !== 8 || lengths.length !== 2 ||
                    lengths.getItem(1).value !== 9) return false;
                let converted = false;
                try {
                    SVGLengthList.prototype.getItem.call(new Proxy(lengths, {}), {
                        valueOf() { converted = true; return 0; }
                    });
                    return false;
                } catch (e) { return e instanceof TypeError && !converted; }
            })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn parent_node_mixin_members_require_the_interface_of_their_prototype() {
    let mut vm = new_storage_html_test_vm("https://parent-node-receivers.test/");
    let result = vm.eval(r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const realm of [window, child]) {
            const other = realm === window ? child : window;
            const doc = other.document.implementation.createHTMLDocument('');
            const receivers = [
                [realm.Document, doc],
                [realm.Element, doc.createElement('div')],
                [realm.DocumentFragment, doc.createDocumentFragment()],
            ];
            let conversions = 0;
            const poison = {toString() { ++conversions; return 'div'; }};
            for (const [owner, target] of receivers) {
                const proto = owner.prototype;
                const children = Object.getOwnPropertyDescriptor(proto, 'children').get;
                if (children.call(target) !== target.children || proto.querySelector.call(target, 'div') !== null)
                    return owner.name + ' valid receiver';
                for (const [otherOwner, wrong] of receivers) {
                    if (otherOwner === owner) continue;
                    for (const name of ['children', 'firstElementChild', 'lastElementChild', 'childElementCount',
                                        'prepend', 'append', 'replaceChildren', 'moveBefore', 'querySelector', 'querySelectorAll']) {
                        const desc = Object.getOwnPropertyDescriptor(proto, name);
                        let error;
                        try { Reflect.apply(desc.get || desc.value, wrong, [poison, poison]); }
                        catch (caught) { error = caught; }
                        if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || conversions)
                            return owner.name + '.' + name + ' on ' + otherOwner.name;
                    }
                }
            }
            const shadow = other.document.createElement('div').attachShadow({mode: 'open'});
            const item = other.document.createElement('span');
            const fragment = realm.DocumentFragment.prototype;
            fragment.append.call(shadow, item);
            if (fragment.querySelector.call(shadow, 'span') !== item) return 'shadow root';
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn element_parent_getters_preserve_native_identity_after_prototype_changes() {
    let mut vm = new_storage_html_test_vm("https://element-parent.test/");
    let result = vm.eval(r#"(() => {
        const child = document.body.appendChild(document.createElement("iframe")).contentWindow;
        for (const realm of [window, child]) {
            const read = name => Object.getOwnPropertyDescriptor(realm.Element.prototype, name).get;
            const children = read("children");
            const first = read("firstElementChild");
            const last = read("lastElementChild");
            for (const doc of [document, child.document]) {
                const owner = doc.createElement("section");
                owner.innerHTML = "head<!--a--><b>left</b>middle<i>right</i>tail";
                const left = first.call(owner);
                const right = last.call(owner);
                const list = children.call(owner);
                if (!left || !right || left === right || list[0] !== left || list[1] !== right)
                    return "initial child order";
                Object.setPrototypeOf(owner, null);
                if (children.call(owner) !== list || first.call(owner) !== left || last.call(owner) !== right)
                    return "lost identity after prototype change";
                left.remove();
                if (list.length !== 1 || first.call(owner) !== right || last.call(owner) !== right)
                    return "live list after removal";
                right.remove();
                if (list.length || first.call(owner) !== null || last.call(owner) !== null)
                    return "text and comment nodes";
                const real = doc.createElement("div");
                let traps = 0;
                const proxy = new Proxy(real, {
                    get() { traps++; },
                    getPrototypeOf() { traps++; }
                });
                const revoked = Proxy.revocable(real, {});
                revoked.revoke();
                const fragment = doc.createDocumentFragment();
                fragment.appendChild(real);
                Object.setPrototypeOf(fragment, realm.Element.prototype);
                for (const wrong of [doc, fragment, doc.createTextNode("x"), doc.createComment(""),
                                     Object.create(real), proxy, revoked.proxy]) {
                    for (const getter of [children, first, last]) {
                        let error;
                        try { getter.call(wrong); } catch (e) { error = e; }
                        if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || traps)
                            return "wrong receiver or exception realm";
                    }
                }
            }
        }
        return "ok";
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
