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
fn borrowed_animation_and_transition_members_use_live_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://animation-receiver-targets.test/");
    vm.eval(r#"
        globalThis.animation = document.body.animate([{opacity: 0}, {opacity: 1}], {duration: 1000});
        globalThis.effect = animation.effect;
        globalThis.transition = document.startViewTransition(() => {});
        globalThis.types = transition.types;
    "#).unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const animationProto = Object.getPrototypeOf(animation);
        const effectProto = Object.getPrototypeOf(effect);
        const transitionProto = Object.getPrototypeOf(transition);
        const typesProto = Object.getPrototypeOf(types);
        Reflect.set(animationProto, 'id', 'shared', animation);
        animationProto.pause.call(animation);
        effectProto.updateTiming.call(effect, {duration: 350});
        if (animation.id !== 'shared' || animation.playState !== 'paused' ||
            effect.getTiming().duration !== 350 || Reflect.get(animationProto, 'effect', animation) !== effect) return false;
        if (Reflect.get(transitionProto, 'types', transition) !== types || Reflect.get(transitionProto, 'finished', transition) !== transition.finished ||
            typesProto.add.call(types, 'slide') !== types || !types.has('slide')) return false;
        let seen = false;
        typesProto.forEach.call(types, (value, key, self) => {
            seen = self === types && value === 'slide' && value === key;
        });
        return seen && typesProto.delete.call(types, 'slide') && types.size === 0;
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
