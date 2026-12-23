use super::*;

#[test]
fn registered_audio_parameters_share_automation_intervals_and_cancellation() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const ctx = new OfflineAudioContext(2, 128, 48000);
        const parameter = ctx.createGain().gain;
        globalThis.parameterView = new Proxy(parameter, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["parameterView"]);
    let result = vm
        .eval(
            r###"(() => {
        if (parameterView.defaultValue !== 1 || parameterView.minValue !== parameter.minValue ||
            parameterView.maxValue !== parameter.maxValue) return 'limits';
        parameterView.automationRate = 'k-rate';
        parameterView.value = 0.25;
        if (parameter.automationRate !== 'k-rate' || parameter.value !== 0.25) return 'attributes';
        parameterView.setValueCurveAtTime(new Float32Array([1, 2]), 1, 2);
        try { parameter.setValueAtTime(0, 2); return 'overlap'; }
        catch (e) { if (e.name !== 'NotSupportedError') throw e; }
        parameterView.cancelScheduledValues(1);
        if (parameter.setValueAtTime(1, 2).linearRampToValueAtTime(2, 3) !== parameter)
            return 'chain';
        parameterView.cancelAndHoldAtTime(2.5);
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn both_ramp_methods_validate_time_and_keep_the_chainable_param() {
    let mut vm = new_storage_html_test_vm("https://schedule-audio-ramps.test/");
    let result = vm.eval(r##"
        (() => {
            const param=new OfflineAudioContext(1,128,48000).createGain().gain;
            for (const name of ['linearRampToValueAtTime','exponentialRampToValueAtTime']) {
                try {param[name](2,-1);return 'negative';} catch(e) {if(!(e instanceof RangeError)) return e.name;}
                if(param[name](2,1)!==param) return name;
            }
            try {param.exponentialRampToValueAtTime(0,2);return 'zero';} catch(e){if(!(e instanceof RangeError))return e.name;}
            return param.linearRampToValueAtTime(0,2)===param?'ok':'linear';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn audio_param_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://audio-param-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const context = new AudioContext(); const param = context.createOscillator().frequency;
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["AudioParam", "defaultValue", "get", param, [], [poison]],
            ["AudioParam", "minValue", "get", param, [], [poison]],
            ["AudioParam", "maxValue", "get", param, [], [poison]],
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
fn audio_param_automation_converts_finite_times_before_scheduling() {
    let mut vm = new_storage_html_test_vm("https://finite-audio-times.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const param = new OfflineAudioContext(1, 8, 8000).createGain().gain;
            for (const method of ['setValueAtTime', 'linearRampToValueAtTime']) {
                for (const time of [NaN, Infinity, -Infinity, -1]) {
                    const order = [];
                    const valueArg = { valueOf() { order.push('value'); return 0.25; } };
                    const timeArg = { valueOf() { order.push('time'); return time; } };
                    try {
                        param[method](valueArg, timeArg);
                        return method + ' accepted ' + time;
                    } catch (e) {
                        const expected = time === -1 ? RangeError : TypeError;
                        if (!(e instanceof expected)) return method + ' ' + time + ' ' + e.name;
                    }
                    if (order.join() !== 'value,time') return method + ' ' + order;
                }
                if (param[method](1, 0) !== param) return method + ' lost chaining';
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
