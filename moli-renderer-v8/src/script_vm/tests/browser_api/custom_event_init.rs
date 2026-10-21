use super::*;

#[test]
fn custom_event_detail_uses_native_prototype_state_and_derived_dictionary() {
    let mut vm = new_parsed_test_vm(
        "https://custom-event-init.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/custom-event-init.js"
        ))
        .expect("CustomEvent WebIDL matrix should complete");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn custom_event_detail_preserves_proxy_payloads_on_borrowed_native_calls() {
    let mut vm = new_storage_html_test_vm("https://custom-event-proxy-payload.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
              const get = Object.getOwnPropertyDescriptor(CustomEvent.prototype, 'detail').get;
              const init = CustomEvent.prototype.initCustomEvent;
              const payload = Proxy.revocable(document.createElement('select'), {});
              const event = new CustomEvent('before', {detail: payload.proxy});
              payload.revoke();
              if (get.call(event) !== payload.proxy) return false;

              init.call(event, 'after', true, false, event);
              if (get.call(event) !== event || event.type !== 'after') return false;
              const revoked = Proxy.revocable(event, {});
              revoked.revoke();
              for (const receiver of [new Proxy(event, {}), revoked.proxy]) {
                try { get.call(receiver); return false; }
                catch (error) { if (!(error instanceof TypeError)) return false; }
              }
              Object.setPrototypeOf(event, null);
              return get.call(event) === event;
            })()"#,
        )
        .unwrap(),
        "true",
    );
}
