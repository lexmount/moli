use super::*;

const RECEIVER_FIXTURE: &str = include_str!("receivers.js");

#[test]
fn xhr_generated_receivers_reject_invalid_objects_before_conversion_in_window() {
    let mut vm = new_storage_test_vm("https://xhr-receivers.test/");
    assert_eq!(
        vm.eval(&format!(
            "{RECEIVER_FIXTURE}\nxhrInvalidReceiverProbe(globalThis, globalThis)"
        ))
        .unwrap(),
        "ok"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn xhr_generated_receivers_reject_invalid_objects_before_conversion_in_worker() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_page_task_executor_test_vm_with_loader("https://xhr-receivers.test/", &loader);
    let script = format!(
        "{RECEIVER_FIXTURE}\nPromise.resolve().then(() => {{ xhrGenuineReceiverProbe(self, self); return xhrInvalidReceiverProbe(self, self); }}).then(value => {{ postMessage(value); close(); }}, error => {{ postMessage(String(error.stack || error)); close(); }});"
    );
    vm.eval(&format!(
        r#"
globalThis.xhrReceiverResult = 'pending';
const worker = new Worker(URL.createObjectURL(new Blob([{}], {{type: 'text/javascript'}})));
worker.onmessage = event => {{ xhrReceiverResult = event.data; }};
worker.onerror = event => {{ xhrReceiverResult = event.message; event.preventDefault(); }};
"#,
        serde_json::to_string(&script).unwrap()
    ))
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "xhrReceiverResult !== 'pending'",
        "true",
        "Worker XHR receiver validation",
    )
    .await;
    assert_eq!(vm.eval("xhrReceiverResult").unwrap(), "ok");
}

#[test]
fn xhr_generated_receivers_preserve_cross_realm_native_objects() {
    let mut vm = new_parsed_test_vm(
        "https://xhr-receivers.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    materialize_single_child_default_realm_for_test(&mut vm, "XHR receiver realm");
    assert_eq!(
        vm.eval(&format!(
            r#"{RECEIVER_FIXTURE}
(() => {{
  const other = document.querySelector('iframe').contentWindow;
  for (const [callee, owner] of [[window, other], [other, window]]) {{
    xhrGenuineReceiverProbe(callee, owner);
    xhrInvalidReceiverProbe(callee, owner);
  }}
  return 'ok';
}})()"#
        ))
        .unwrap(),
        "ok"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn xhr_generated_receivers_keep_state_and_loads_across_realms() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://xhr-realms.test/", &loader);
    vm.eval("document.body.innerHTML = '<iframe></iframe>';")
        .unwrap();
    vm.eval(
        "globalThis.xhrOwner = document.querySelector('iframe').contentWindow; globalThis.realXhr = new xhrOwner.XMLHttpRequest(); globalThis.realUpload = realXhr.upload;",
    ).unwrap();
    vm.eval(r#"
globalThis.xhrRealmResult = 'pending';
(async () => {
  const assert = (condition, message) => { if (!condition) throw Error(message); };
  for (const realm of [window, xhrOwner]) {
    const prototype = realm.XMLHttpRequest.prototype;
    const property = name => Object.getOwnPropertyDescriptor(prototype, name);
    property('timeout').set.call(realXhr, 12345);
    assert(realXhr.timeout === 12345, 'borrowed setter writes the native timeout');
    realXhr.timeout = 0;
    assert(property('timeout').get.call(realXhr) === 0, 'borrowed getter reads the native timeout');
    property('withCredentials').set.call(realXhr, true);
    assert(realXhr.withCredentials, 'borrowed setter writes native credentials');
    property('responseType').set.call(realXhr, '');
    assert(property('upload').get.call(realXhr) === realUpload, 'native upload identity');
    const onload = Object.getOwnPropertyDescriptor(realm.XMLHttpRequestEventTarget.prototype, 'onload');
    for (const target of [realXhr, realUpload]) {
      let calls = 0;
      const listener = function(event) {
        assert(this === target && event.target === target, 'native event target identity');
        calls++;
      };
      onload.set.call(target, listener);
      assert(onload.get.call(target) === listener && target.onload === listener, 'shared handler state');
      realm.EventTarget.prototype.dispatchEvent.call(target, new realm.Event('load'));
      assert(calls === 1, 'registered handler reaches the native listener registry');
      target.onload = null;
      assert(onload.get.call(target) === null, 'borrowed getter observes handler removal');
    }
    let traps = 0, conversions = 0;
    const author = new Proxy(realXhr, {get() { traps++; throw 42; }, getPrototypeOf() { traps++; throw 42; }});
    try { property('timeout').set.call(author, {valueOf() { conversions++; return 1; }}); throw Error('accepted author Proxy'); }
    catch (error) { assert(Object.getPrototypeOf(error) === realm.TypeError.prototype, 'author wrapper has no native identity'); }
    assert(traps === 0 && conversions === 0, 'reject author wrapper before author code');
  }
  Object.setPrototypeOf(realXhr, null);
  Object.setPrototypeOf(realUpload, null);
  for (const realm of [window, xhrOwner]) {
    const prototype = realm.XMLHttpRequest.prototype;
    const property = name => Object.getOwnPropertyDescriptor(prototype, name);
    for (const sender of [XMLHttpRequest.prototype, xhrOwner.XMLHttpRequest.prototype]) {
      const url = URL.createObjectURL(new Blob(['native reply'], {type: 'text/plain'}));
      prototype.open.call(realXhr, 'GET', url);
      URL.revokeObjectURL(url);
      const onloadend = Object.getOwnPropertyDescriptor(realm.XMLHttpRequestEventTarget.prototype, 'onloadend');
      const done = new Promise(resolve => onloadend.set.call(realXhr, resolve));
      sender.send.call(realXhr);
      await done;
      assert(property('readyState').get.call(realXhr) === 4, 'native DONE state');
      assert(property('status').get.call(realXhr) === 200, 'captured Blob load survives revocation');
      assert(property('responseText').get.call(realXhr) === 'native reply', 'shared response text');
      assert(property('response').get.call(realXhr) === 'native reply', 'shared response value');
      assert(prototype.getResponseHeader.call(realXhr, 'content-type') === 'text/plain', 'shared response headers');
      assert(prototype.getAllResponseHeaders.call(realXhr).includes('content-type: text/plain\r\n'), 'shared serialized headers');
      prototype.abort.call(realXhr);
      assert(property('readyState').get.call(realXhr) === 0, 'native abort resets the same state');
    }
  }
  xhrRealmResult = 'ok';
})().catch(error => { xhrRealmResult = String(error.stack || error); });
"#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "xhrRealmResult !== 'pending'",
        "true",
        "cross-realm XHR loading",
    )
    .await;
    assert_eq!(vm.eval("xhrRealmResult").unwrap(), "ok");
}
