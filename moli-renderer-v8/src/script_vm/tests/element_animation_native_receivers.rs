use super::*;

#[test]
fn element_animation_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://element-animation-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const element = document.createElement('div'); document.body.append(element);
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["Element", "getAnimations", "method", element, [], [poison]],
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
fn registered_animation_and_transition_wrappers_share_state_and_keep_set_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://animation-receiver-targets.test/");
    vm.eval(r#"
        globalThis.animation = document.body.animate([{opacity: 0}, {opacity: 1}], {duration: 1000});
        globalThis.effect = animation.effect;
        globalThis.transition = document.startViewTransition(() => {});
        globalThis.types = transition.types;
    "#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for (name, wrapped) in [
            ("animation", "animationProxy"),
            ("effect", "effectProxy"),
            ("transition", "transitionProxy"),
            ("types", "typesProxy"),
        ] {
            let key = crate::util::v8str(scope, name);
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
        animationProxy.id = 'shared';
        animationProxy.pause();
        effectProxy.updateTiming({duration: 350});
        if (animation.id !== 'shared' || animation.playState !== 'paused' ||
            effect.getTiming().duration !== 350 || animationProxy.effect !== effect) return false;
        if (transitionProxy.types !== types || transitionProxy.finished !== transition.finished ||
            typesProxy.add('slide') !== typesProxy || !types.has('slide')) return false;
        let seen = false;
        typesProxy.forEach((value, key, self) => {
            seen = self === typesProxy && value === 'slide' && value === key;
        });
        return seen && typesProxy.delete('slide') && types.size === 0;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn view_transition_promise_getters_reject_invalid_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://view-transition-promise-getters-reject-invalid-receivers.test/",
    );
    let result = vm
        .evaluate_expression_payload_with_await(
            r#"
(async () => {
    const value = document.startViewTransition(() => {});
    for (const name of ["ready", "finished", "updateCallbackDone"]) {
        const get = Object.getOwnPropertyDescriptor(ViewTransition.prototype, name).get;
        const promise = get.call(value);
        if (!(promise instanceof Promise) || promise !== value[name]) return name + " identity";
        for (const receiver of [{}, Object.create(value)]) {
            const invalid = get.call(receiver);
            if (!(invalid instanceof Promise) ||
                !await invalid.then(() => false, error => error instanceof TypeError)) {
                return name + " receiver";
            }
        }
    }
    return "ok";
})()
"#,
            true,
            false,
        )
        .unwrap();
    assert_eq!(result["value"], "ok");
}
