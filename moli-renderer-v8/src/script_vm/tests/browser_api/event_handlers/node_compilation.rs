use super::*;

#[test]
fn inline_handler_source_ignores_foreign_onclick() {
    let mut vm = new_parsed_test_vm(
        "https://inline-handler-attribute.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const el = document.createElement('button');
          document.body.append(el);
          el.setAttributeNS('urn:other', 'onclick', 'this.dataset.hit = "foreign"');
          el.click();
          if (el.dataset.hit !== undefined) return false;
          el.setAttributeNS(null, 'onclick', 'this.dataset.hit = "native"');
          el.click();
          if (el.dataset.hit !== 'native') return false;
          el.removeAttributeNS(null, 'onclick');
          el.dataset.hit = 'removed';
          el.click();
          return el.dataset.hit === 'removed' && el.onclick === null;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn handler_parse_errors_report_native_details_without_author_stack_hooks() {
    let mut vm = new_parsed_test_vm(
        "https://handler-compilation-stack.test/",
        "<!doctype html><body></body>",
    );
    let result = vm.eval(r#"
(() => {
  const frame = document.body.appendChild(document.createElement('iframe'));
  const results = [];
  for (const w of [window, frame.contentWindow]) {
    let reads = 0;
    const errors = [];
    const previous = Object.getOwnPropertyDescriptor(w.Error, 'prepareStackTrace');
    const onError = event => {
      event.preventDefault();
      errors.push([event.error instanceof w.SyntaxError, typeof event.message === 'string', event.message.length > 0]);
    };
    w.addEventListener('error', onError);
    Object.defineProperty(w.Error, 'prepareStackTrace', {
      configurable: true,
      get() { reads++; throw new Error('author stack getter must not run'); }
    });
    try {
      const element = w.document.body.appendChild(w.document.createElement('button'));
      element.setAttribute('onclick', '}');
      const handler = element.onclick;
      results.push({isNull: handler === null, reads, errors});
      element.remove();
    } finally {
      w.removeEventListener('error', onError);
      if (previous) Object.defineProperty(w.Error, 'prepareStackTrace', previous);
      else delete w.Error.prepareStackTrace;
    }
  }
  frame.remove();
  return JSON.stringify(results);
})()
"#).expect("parse error diagnostics should not execute author stack hooks");
    assert_eq!(
        result,
        r#"[{"isNull":true,"reads":0,"errors":[[true,true,true]]},{"isNull":true,"reads":0,"errors":[[true,true,true]]}]"#
    );
}

#[test]
fn failed_inline_handlers_keep_their_slot_until_explicitly_deactivated() {
    let mut vm = new_storage_html_test_vm(
        "https://failed-inline-handlers-keep-their-slot-until-explicitly-deactivated.test/",
    );
    let result = vm.eval(r#"
        (() => {
          for (const isWindow of [false, true]) {
            for (const trigger of ["read", "dispatch"]) {
              for (const action of ["keep", "replace", "clear", "remove"]) {
                const holder = document.createElement(isWindow ? "body" : "button");
                const target = isWindow ? window : holder;
                const type = isWindow ? "resize" : "click";
                const key = "on" + type;
                const order = [];
                const before = () => order.push("before");
                const after = () => order.push("after");
                const replace = () => { order.push("handler"); return false; };
                const errors = [];
                function onError(event) {
                  event.preventDefault();
                  errors.push(event.error instanceof SyntaxError && target[key] === null);
                  if (action === "replace") target[key] = replace;
                  if (action === "clear") target[key] = null;
                  if (action === "remove") holder.removeAttribute(key);
                }
                window.addEventListener("error", onError);
                target.addEventListener(type, before);
                holder.setAttribute(key, "}");
                target.addEventListener(type, after);
                if (trigger === "read") {
                  if (target[key] !== null) return false;
                } else {
                  target.dispatchEvent(new Event(type));
                  if (order.join() !== "before,after") return false;
                  order.length = 0;
                }
                if (action !== "replace") {
                  if (target[key] !== null) return false;
                  target[key] = replace;
                }
                if (target.dispatchEvent(new Event(type, {cancelable: true}))) return false;
                if (errors.length !== 1 || !errors[0]) return false;
                const cleared = action === "clear" || action === "remove";
                if (order.join() !== (cleared ? "before,after,handler" : "before,handler,after")) return false;
                target[key] = null;
                target.removeEventListener(type, before);
                target.removeEventListener(type, after);
                window.removeEventListener("error", onError);
              }
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}
