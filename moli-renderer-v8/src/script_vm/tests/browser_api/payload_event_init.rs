use super::*;

#[test]
fn payload_events_derive_required_and_optional_native_payloads_before_state() {
    let mut vm = new_storage_html_test_vm("https://payload-event-dictionary.test/");
    vm.eval(&format!("globalThis.payloadFixtureResult='pending'; ({}).then(value=>payloadFixtureResult=value,error=>payloadFixtureResult=String(error.stack||error));", include_str!("../../../../tests/fixtures/payload-event-dictionary.js"))).unwrap();
    vm.eval("0").unwrap();
    assert_eq!(vm.eval("String(payloadFixtureResult)").unwrap(), "true");
}

#[test]
fn pointer_event_sequence_conversion_preserves_iterator_errors() {
    let mut vm = new_parsed_test_vm(
        "https://pointer-event-sequence-conversion-preserves.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const [key, next] of [['coalescedEvents', 'height'], ['predictedEvents', 'pressure']]) {
    const trace = [];
    const marker = {};
    const samples = {
      *[Symbol.iterator]() {
        trace.push('first');
        yield new PointerEvent('pointermove');
        trace.push('throw');
        throw marker;
      }
    };
    try {
      new PointerEvent('pointermove', {
        [key]: samples,
        get [next]() { trace.push(next); return 1; }
      });
      return 'accepted';
    } catch (e) {
      if (e !== marker) throw e;
    }
    if (trace.join() !== 'first,throw') return key + ':' + trace;
  }
  return 'ok';
})()
"#,
        )
        .expect("propagate PointerEvent sample iterator errors");
    assert_eq!(result, "ok");
}

#[test]
fn rejection_event_retains_foreign_promises_without_reading_then() {
    let mut vm = new_parsed_test_vm(
        "https://reject.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm.eval(r###"
    (() => {

        const child = document.querySelector('iframe').contentWindow;
        const promise = child.Promise.resolve(12);
        let reads = 0;
        Object.defineProperty(promise, 'then', { get() { ++reads; throw new Error('unexpected then'); } });
        const event = new PromiseRejectionEvent('unhandledrejection', { promise });
        if (event.promise !== promise || reads !== 0) return 'identity';
        for (const init of [{}, {promise: undefined}]) {
            try { new PromiseRejectionEvent('x', init); return 'accepted'; }
            catch (e) { if (!(e instanceof TypeError)) return e.name; }
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}
