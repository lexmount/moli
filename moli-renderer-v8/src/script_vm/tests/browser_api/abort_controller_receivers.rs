use super::*;

#[test]
fn abort_controller_receivers_use_native_brands_and_callee_realms() {
    let mut vm = new_parsed_test_vm(
        "https://abort-controller-receivers.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/abort-controller-receivers.js"
        ))
        .expect("AbortController receiver matrix should complete");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn abort_controller_keeps_proxy_reasons_but_rejects_proxy_receivers() {
    let mut vm = new_storage_html_test_vm("https://abort-controller-receiver.test/");
    let result = vm
        .eval(
            r#"(() => {
                const controller = new AbortController();
                const signal = controller.signal;
                const get = Object.getOwnPropertyDescriptor(AbortController.prototype, 'signal').get;
                Object.setPrototypeOf(controller, null);
                let traps = 0;
                const handler = {
                    get() { traps++; throw Error('get trap'); },
                    getPrototypeOf() { traps++; throw Error('prototype trap'); }
                };
                const author = new Proxy(controller, handler);
                const reason = new Proxy(document.createElement('select'), handler);
                for (const call of [() => get.call(author), () => AbortController.prototype.abort.call(author)]) {
                    try { call(); return false; }
                    catch (error) { if (!(error instanceof TypeError)) throw error; }
                }
                if (signal.aborted || get.call(controller) !== signal) return false;
                AbortController.prototype.abort.call(controller, reason);
                return signal.aborted && signal.reason === reason && get.call(controller) === signal && traps === 0;
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}
