use super::*;

#[test]
fn body_and_frameset_window_handlers_validate_native_interface_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://body-handler-brands.test/");
    let result = vm
        .eval(include_str!("body_window_handler_receivers.js"))
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(__bodyWindowHandlerResults.failures)")
            .unwrap(),
        "[]"
    );
    assert_eq!(result, "true");
}

#[test]
fn body_handlers_reject_proxies_and_preserve_window_dispatch() {
    let mut vm = new_storage_page_task_executor_test_vm("https://body-handler-proxy.test/");
    vm.eval("globalThis.nativeBody = document.createElement('body')")
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              const assert = (ok, message) => { if (!ok) throw Error(message); };
              const descriptor = Object.getOwnPropertyDescriptor(HTMLBodyElement.prototype, 'onmessage');
              const callback = () => {};
              try {
                descriptor.set.call(nativeBody, callback);
                assert(descriptor.get.call(nativeBody) === callback && window.onmessage === callback, 'body handler forwards to Window');
                let traps = 0;
                const trap = () => { traps++; throw Error('author trap'); };
                for (const receiver of [new Proxy(nativeBody, {get: trap, getPrototypeOf: trap}), Object.create(nativeBody)]) {
                  let error;
                  try { descriptor.set.call(receiver, null); } catch (value) { error = value; }
                  assert(error instanceof TypeError, 'author wrapper rejects');
                }
                assert(traps === 0 && window.onmessage === callback, 'receiver validation has no author side effects');
                return true;
              } finally { window.onmessage = null; }
            })()"#
        )
        .unwrap(),
        "true"
    );
}
