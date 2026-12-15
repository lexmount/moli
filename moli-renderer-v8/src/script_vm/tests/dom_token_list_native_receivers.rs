use super::*;

#[test]
fn dom_token_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://dom-token-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const element = document.createElement('div'); const tokens = element.classList;
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["DOMTokenList", "length", "get", tokens, [], [poison]],
            ["DOMTokenList", "value", "get", tokens, [], [poison]],
            ["DOMTokenList", "value", "set", tokens, ['alpha beta'], [poison]],
            ["DOMTokenList", "contains", "method", tokens, ['alpha'], [poison]],
            ["DOMTokenList", "add", "method", tokens, ['gamma'], [poison]],
            ["DOMTokenList", "remove", "method", tokens, ['gamma'], [poison]],
            ["DOMTokenList", "toggle", "method", tokens, ['delta', false], [poison]],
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
fn borrowed_token_list_getters_create_live_lists_in_the_element_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-token-list-getters-create-live-lists-in-the-element-realm.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          document.body.innerHTML = '<iframe></iframe>';
          const other = document.querySelector('iframe').contentWindow;
          for (const [caller, owner] of [[window, other], [other, window]]) {
            for (const [iface, prop, attr] of [
              ["Element", "part", "part"], ["Element", "classList", "class"],
              ["HTMLAnchorElement", "relList", "rel"]
            ]) {
              const element = owner.document.createElement('a');
              const get = Object.getOwnPropertyDescriptor(caller[iface].prototype, prop).get;
              const tokens = get.call(element);
              if (Object.getPrototypeOf(tokens) !== owner.DOMTokenList.prototype ||
                  tokens !== element[prop] || tokens !== get.call(element)) return false;
              tokens.add('first');
              if (element.getAttribute(attr) !== 'first') return false;
              element.setAttribute(attr, 'second');
              if (tokens.value !== 'second') return false;
            }
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}
