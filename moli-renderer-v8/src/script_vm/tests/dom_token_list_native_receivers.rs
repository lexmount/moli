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
fn dom_token_list_resolves_a_registered_proxy_to_the_native_tokens() {
    let mut vm = new_storage_page_task_executor_test_vm("https://dom-token-list-proxy.test/");
    vm.eval("globalThis.nativeTokenElement = document.createElement('div'); nativeTokenElement.className = 'first'")
        .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "nativeTokenElement");
        let element = global
            .get(scope, key.into())
            .unwrap()
            .try_cast::<v8::Object>()
            .unwrap();
        let key = crate::util::v8str(scope, "classList");
        let list = element
            .get(scope, key.into())
            .unwrap()
            .try_cast::<v8::Object>()
            .unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, list, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        let key = crate::util::v8str(scope, "nativeTokenProxy");
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"
        const nativeLength = Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'length').get;
        let before = nativeLength.call(nativeTokenProxy);
        DOMTokenList.prototype.add.call(nativeTokenProxy, 'second');
        [before, nativeLength.call(nativeTokenProxy), nativeTokenElement.className].join('|');
    "#
        )
        .unwrap(),
        "1|2|first second"
    );
}
