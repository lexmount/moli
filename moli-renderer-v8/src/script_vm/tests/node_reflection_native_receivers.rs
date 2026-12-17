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
