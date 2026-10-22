use super::*;

#[test]
fn console_overrides_are_lazy_data_properties_in_the_owning_realm() {
    use crate::console_forwarding::CONSOLE_METHOD_BUILDS;

    let before = CONSOLE_METHOD_BUILDS.get();
    let mut vm = new_storage_html_test_vm("https://lazy-console.test/");
    assert_eq!(CONSOLE_METHOD_BUILDS.get(), before);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const names = Object.keys(console);
            if (!names.includes("log") || !Object.hasOwn(console, "profileEnd")) return false;
            console.time = 42;
            return console.time === 42 && delete console.clear && !("clear" in console);
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(CONSOLE_METHOD_BUILDS.get(), before);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const descriptor = Object.getOwnPropertyDescriptor(console, "log");
            const log = descriptor.value;
            return descriptor.writable && descriptor.configurable && descriptor.enumerable &&
                log === console.log && log.name === "log" && log.length === 0 &&
                !Object.hasOwn(log, "prototype") && log.call(null, "test") === undefined;
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(CONSOLE_METHOD_BUILDS.get(), before + 1);
    assert_eq!(
        vm.eval(r#"(() => {
            const frame = document.createElement('iframe');
            document.documentElement.appendChild(frame);
            const child = frame.contentWindow;
            const method = Reflect.get(child.console, 'timeLog', console);
            return method === child.console.timeLog && method !== console.timeLog &&
                method.name === "timeLog" && Object.getPrototypeOf(method) === child.Function.prototype;
        })()"#).unwrap(),
        "true"
    );
    assert_eq!(CONSOLE_METHOD_BUILDS.get(), before + 3);
}

#[cfg(feature = "devtools")]
#[test]
fn inspector_can_read_console_memory_in_side_effect_free_evaluation() {
    let mut vm = new_storage_test_vm("https://console-memory-inspector.test/");
    let output = vm.dispatch_inspector_protocol_message(
        r#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"console.memory","throwOnSideEffect":true}}"#,
    ).unwrap();
    let reply = output
        .iter()
        .find(|message| message["id"] == 1)
        .expect("Inspector reply");
    assert!(reply["result"]["exceptionDetails"].is_null(), "{reply}");
    assert_eq!(reply["result"]["result"]["type"], "object", "{reply}");
}

#[test]
fn window_console_preserves_the_native_namespace_and_shares_legacy_memory() {
    let mut vm = new_parsed_test_vm(
        "https://console-namespace.test/",
        "<!doctype html><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  'use strict';
  const child = document.querySelector('iframe').contentWindow;
  for (const realm of [window, child]) {
    const {console, Object, Symbol} = realm;
    const prototype = Object.getPrototypeOf(console);
    const globalDescriptor = Object.getOwnPropertyDescriptor(realm, 'console');
    const tag = Object.getOwnPropertyDescriptor(console, Symbol.toStringTag);
    if (!(globalDescriptor.value === console && !globalDescriptor.enumerable &&
          globalDescriptor.configurable && globalDescriptor.writable &&
          Object.getOwnPropertyNames(prototype).length === 0 &&
          Object.getPrototypeOf(prototype) === Object.prototype &&
          Object.prototype.toString.call(console) === '[object console]' &&
          tag.value === 'console' && tag.configurable && !tag.enumerable && !tag.writable &&
          !('exception' in console))) return false;
    for (const name of ['log', 'dir', 'dirxml', 'timeStamp', 'context']) {
      const method = Object.getOwnPropertyDescriptor(console, name);
      if (!(method.enumerable && method.configurable && method.writable &&
            typeof method.value === 'function' && method.value.name === name &&
            method.value.length === (name === 'context' ? 1 : 0) &&
            Object.getPrototypeOf(method.value) === realm.Function.prototype)) return false;
    }
    const named = console.context('fixture');
    if (!(typeof named.log === 'function' && typeof named.timeStamp === 'function')) return false;
    const names = Object.getOwnPropertyNames(console);
    if (names.indexOf('createTask') < 0 ||
        names.indexOf('memory') !== names.indexOf('createTask') + 1) return false;
    const memory = console.memory;
    const descriptor = Object.getOwnPropertyDescriptor(console, 'memory');
    console.memory = 1;
    if (!(descriptor.enumerable && descriptor.configurable && descriptor.get.length === 0 &&
          descriptor.set.length === 1 && console.memory !== memory &&
          Object.prototype.toString.call(memory) === '[object MemoryInfo]' &&
          Object.getPrototypeOf(memory) === Object.getPrototypeOf(realm.performance.memory) &&
          memory.totalJSHeapSize >= memory.usedJSHeapSize)) return false;
  }
  return Object.getPrototypeOf(console) !== Object.getPrototypeOf(child.console) &&
         Object.getPrototypeOf(console.memory) !== Object.getPrototypeOf(child.console.memory);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn console_namespace_uses_its_realm_intrinsics_and_webidl_descriptors() {
    let mut vm = new_storage_html_test_vm("https://console-namespace.test/");
    let source = format!(
        r#"(() => {{
const probe = {};
const iframe = document.createElement('iframe');
document.body.appendChild(iframe);
try {{
  return probe(globalThis) && probe(iframe.contentWindow) &&
    Object.getPrototypeOf(console) !== Object.getPrototypeOf(iframe.contentWindow.console);
}} finally {{ iframe.remove(); }}
}})()"#,
        include_str!("console_namespace.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "true");
}

#[test]
fn console_reporting_does_not_add_page_object_conversions() {
    let mut vm = new_storage_test_vm("https://console-reporting.test/");
    let result = vm.eval(r#"
(() => {
  const hits = [];
  let functionConversions = 0;
  const object = {
    get property() { hits.push('getter'); return 1; },
    toJSON() { hits.push('toJSON'); return {}; },
    toString() { hits.push('toString'); return 'object'; },
    [Symbol.toPrimitive]() { hits.push('toPrimitive'); return 'object'; }
  };
  const proxy = new Proxy({}, {
    get() { hits.push('Proxy.get'); },
    ownKeys() { hits.push('Proxy.ownKeys'); return []; },
    getOwnPropertyDescriptor() { hits.push('Proxy.getOwnPropertyDescriptor'); }
  });
  const fn = function named() {};
  fn.toString = () => { functionConversions++; return 'function'; };
  const error = new Error('console');
  Object.defineProperty(error, 'stack', {enumerable: true, get() { hits.push('stack'); return 'stack'; }});
  for (const method of ['log','info','warn','error','debug','trace']) {
    console[method](object, proxy, fn, error, Symbol('console'), 1n);
  }
  // Chromium's original V8 console converts a function once per call. The
  // renderer reporting copy must not add another conversion to that path.
  return JSON.stringify([hits, functionConversions]);
})()
"#).unwrap();
    assert_eq!(result, "[[],6]");
}

#[test]
fn console_reporting_cannot_turn_a_throwing_conversion_into_a_page_exception() {
    let mut vm = new_storage_test_vm("https://console-reporting.test/");
    assert_eq!(
        vm.eval(
            r#"
const object = {
  [Symbol.toPrimitive]() { throw new Error('conversion must not run'); },
  toJSON() { throw new Error('serialization must not run'); }
};
console.log(object);
'continued'
"#
        )
        .unwrap(),
        "continued"
    );
}

#[test]
fn console_reporting_does_not_read_a_page_prepare_stack_trace_getter() {
    let mut vm = new_storage_test_vm("https://console-reporting.test/");
    let result = vm
        .eval(
            r#"
(() => {
  let hits = 0;
  const original = Object.getOwnPropertyDescriptor(Error, 'prepareStackTrace');
  Object.defineProperty(Error, 'prepareStackTrace', {
    configurable: true,
    get() { hits++; return () => 'page stack'; }
  });
  try {
    console.log(new Error('console'));
    const afterConsole = hits;
    void new Error('explicit stack').stack;
    return `${afterConsole}|${hits}`;
  } finally {
    delete Error.prepareStackTrace;
    if (original) Object.defineProperty(Error, 'prepareStackTrace', original);
  }
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "0|1");
}

#[test]
fn console_labels_convert_once_and_preserve_exceptions_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://console-labels.test/");
    let source = format!(
        r#"(() => {{
const probe = {};
const iframe = document.createElement('iframe');
document.body.appendChild(iframe);
try {{
  const results = [probe(globalThis), probe(iframe.contentWindow)];
  if (results.some(rows => rows.length !== 70)) throw new Error('incomplete label matrix');
  return JSON.stringify(results.flat().filter(row => !row.passed));
}} finally {{ iframe.remove(); }}
}})()"#,
        include_str!("console_labels.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "[]");
}
