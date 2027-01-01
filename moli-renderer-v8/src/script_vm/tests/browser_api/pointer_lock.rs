use super::*;

#[test]
fn pointer_lock_getters_belong_to_each_document_or_shadow_root_interface() {
    let mut vm = new_parsed_test_vm(
        "https://pointer-lock-shadow-root-owner.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const get = proto=>Object.getOwnPropertyDescriptor(proto,'pointerLockElement');
  const shadow=get(ShadowRoot.prototype);
  if (!shadow || !shadow.enumerable || shadow.set || document.pointerLockElement!==null) return 'descriptor';
  for (const mode of ['open','closed']) {
    const root=document.createElement('div').attachShadow({mode});
    if (root.pointerLockElement!==null) return mode;
    for (const [d,owner] of [[get(Document.prototype),root],[shadow,document]]) {
      try {d.get.call(owner);return 'brand';}
      catch(e){if (!(e instanceof TypeError)) throw e;}
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("expose pointerLockElement on ShadowRoot");
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn pointer_lock_without_activation_queues_errors_and_rejects_each_promise() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_test_vm(
        "https://pointer-lock-no-activation.test/",
        "<!doctype html><html><body></body></html>",
    );

    let before = vm
        .eval(
            r#"
(() => {
  globalThis.__pointerLockErrors = [];
  globalThis.__pointerLockRejections = [];
  document.onpointerlockerror = event => {
    __pointerLockErrors.push([
      event.type,
      event.isTrusted,
      event.bubbles,
      event.cancelable
    ].join(":"));
  };
  const first = document.body.requestPointerLock();
  const second = document.body.requestPointerLock();
  first.catch(error => __pointerLockRejections.push(error.name));
  second.catch(error => __pointerLockRejections.push(error.name));
  return JSON.stringify({
    methodType: typeof document.body.requestPointerLock,
    methodLength: document.body.requestPointerLock.length,
    promises: first instanceof Promise && second instanceof Promise && first !== second,
    initialTarget: document.pointerLockElement,
    errorAccessor: Object.hasOwn(Document.prototype, "onpointerlockerror"),
    changeAccessor: Object.hasOwn(Document.prototype, "onpointerlockchange"),
    errors: __pointerLockErrors.length,
    rejections: __pointerLockRejections.length
  });
})()
"#,
        )
        .expect("pointer lock rejection setup should evaluate");

    assert_eq!(
        before,
        r#"{"methodType":"function","methodLength":0,"promises":true,"initialTarget":null,"errorAccessor":true,"changeAccessor":true,"errors":0,"rejections":0}"#,
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("pointer lock error tasks should drain");

    let after = vm
        .eval(
            r#"
JSON.stringify({
  errors: __pointerLockErrors,
  rejections: __pointerLockRejections.sort(),
  target: document.pointerLockElement
})
"#,
        )
        .expect("pointer lock rejection result should evaluate");
    assert_eq!(
        after,
        r#"{"errors":["pointerlockerror:true:false:false","pointerlockerror:true:false:false"],"rejections":["NotAllowedError","NotAllowedError"],"target":null}"#,
    );
}

#[tokio::test]
async fn activated_pointer_lock_reports_unsupported_after_observable_option_conversion() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_test_vm(
        "https://pointer-lock-unsupported.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm.evaluate_expression_payload_with_await(
        r#"
(() => {
  globalThis.__pointerLockUnsupported = [];
  globalThis.__pointerLockOptionReads = 0;
  document.addEventListener("pointerlockerror", () => {
    __pointerLockUnsupported.push("error");
  });
  const options = {
    get unadjustedMovement() {
      __pointerLockOptionReads++;
      return false;
    }
  };
  document.body.requestPointerLock(options).catch(error => {
    __pointerLockUnsupported.push(error.name);
  });
  return JSON.stringify({
    optionReads: __pointerLockOptionReads,
    target: document.pointerLockElement,
    exitUndefined: document.exitPointerLock() === undefined
  });
})()
"#,
        false,
        true,
    );
    assert_eq!(
        result.expect("activated pointer lock request should evaluate")["value"],
        r#"{"optionReads":1,"target":null,"exitUndefined":true}"#,
    );

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("unsupported pointer lock error task should drain");
    assert_eq!(
        vm.eval("__pointerLockUnsupported.join('|')")
            .expect("unsupported pointer lock result should evaluate"),
        "error|NotSupportedError",
    );
}

#[test]
fn pointer_lock_rejects_receiver_and_dictionary_errors_as_promises() {
    let mut vm = new_storage_html_test_vm(
        "https://pointer-lock-rejects-receiver-and-dictionary-errors-as-promises.test/",
    );
    let result = vm
        .evaluate_expression_payload_with_await(
            r#"
(async () => {
    const request = Element.prototype.requestPointerLock;
    let reads = 0;
    const options = { get unadjustedMovement() { reads++; return true; } };
    const invalid = request.call(Object.create(document.body), options);
    if (!(invalid instanceof Promise) ||
        !await invalid.then(() => false, error => error instanceof TypeError)) {
        return "receiver";
    }
    if (reads) return "converted before checking receiver";
    const badOptions = request.call(document.body, 1);
    if (!(badOptions instanceof Promise) ||
        !await badOptions.then(() => false, error => error instanceof TypeError)) {
        return "dictionary";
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
