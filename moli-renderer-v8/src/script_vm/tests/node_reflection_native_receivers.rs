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
fn node_and_svg_list_methods_use_the_registered_target() {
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
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for (original, wrapped) in [
            ("owner", "nodeProxy"),
            ("lengths", "listProxy"),
            ("transform", "transformProxy"),
        ] {
            let key = crate::util::v8str(scope, original);
            let value = global.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(value).unwrap();
            let handler = v8::Object::new(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            let key = crate::util::v8str(scope, wrapped);
            assert_eq!(
                global.create_data_property(scope, key.into(), proxy.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const child = document.createTextNode('value');
                if (nodeProxy.appendChild(child) !== child || child.parentNode !== owner ||
                    !nodeProxy.hasChildNodes() || nodeProxy.textContent !== 'value') return false;
                if (nodeProxy.removeChild(child) !== child || owner.hasChildNodes()) return false;
                transformProxy.setTranslate(12, 34);
                if (transform.matrix.e !== 12 || transform.matrix.f !== 34 ||
                    !text.getAttribute('transform').includes('12')) return false;
                transformProxy.matrix.e = 56;
                if (transform.matrix.e !== 56 || !text.getAttribute('transform').includes('56')) return false;
                if (listProxy.length !== 2 || listProxy.getItem(1) !== lengths.getItem(1)) return false;
                text.setAttribute('x', '7 8 9');
                if (listProxy.removeItem(1).value !== 8 || lengths.length !== 2 ||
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
