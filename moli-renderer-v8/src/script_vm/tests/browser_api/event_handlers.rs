use super::*;

mod beforeunload_return;
mod child_window;
mod compilation;
mod csp_admission;
mod device_handlers;
mod document_replacement;
mod object_values;
mod parser_merged_body;
mod popup;
mod popup_callback_owner;
mod popup_window;
mod surface;
mod window_receivers;

#[test]
fn document_visibility_handler_is_native_and_can_be_cleared() {
    let mut vm = new_storage_html_test_vm("https://visibility-handler.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const descriptor = Object.getOwnPropertyDescriptor(Document.prototype, "onvisibilitychange");
    const isAccessor = typeof descriptor?.get === "function" && typeof descriptor?.set === "function";
    const initiallyNull = document.onvisibilitychange === null;
    const calls = [];
    let listeners = 0;
    document.addEventListener("visibilitychange", () => ++listeners);
    document.onvisibilitychange = function (event) {
        calls.push(this === document && event.currentTarget === document);
    };
    document.dispatchEvent(new Event("visibilitychange"));
    document.onvisibilitychange = null;
    document.dispatchEvent(new Event("visibilitychange"));
    return JSON.stringify([isAccessor, initiallyNull, calls, listeners, document.onvisibilitychange === null]);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, r#"[true,true,[true],2,true]"#);
}

#[test]
fn listener_names_preserve_latin1_and_unpaired_utf16_code_units() {
    let mut vm = new_storage_test_vm("https://listener-names.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const target = new EventTarget();
          const names = ['tick', 'caf\xe9', 'x\0y', '\ud800', '\udc00', '\ufffd', '字'];
          const seen = [];
          const handler = e => seen.push(names.indexOf(e.type));
          for (const name of names) target.addEventListener(name, handler);
          for (const name of names) target.dispatchEvent(new Event(name));
          for (const i of [1, 3]) target.removeEventListener({toString: () => names[i]}, handler);
          for (const name of names) target.dispatchEvent(new Event(name));
          return seen.join();
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "0,1,2,3,4,5,6,0,2,4,5,6");
}

#[test]
fn native_mouse_event_coordinate_accessors() {
    let mut vm = new_storage_test_vm("https://event-accessors.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const get = Object.getOwnPropertyDescriptor(MouseEvent.prototype, 'clientX').get;
  const event = new MouseEvent('mousedown', {clientX: 7});
  let rejected = false;
  try { get.call({}); } catch (error) { rejected = error instanceof TypeError; }
  return String(get.call(event) === 7 && rejected);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn popup_window_content_handlers_obey_the_popup_csp_without_blocking_idl_handlers() {
    let mut vm = new_storage_test_vm("https://popup-window-content-csp.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open();
  try {
    const trace = w.__trace = [];
    const meta = w.document.createElement('meta');
    meta.httpEquiv = 'Content-Security-Policy';
    meta.content = "script-src-attr 'none'";
    w.document.head.appendChild(meta);
    w.addEventListener('resize', () => trace.push('before'));
    w.document.body.setAttribute('onresize', `__trace.push('blocked');`);
    w.addEventListener('resize', () => trace.push('after'));
    const blocked = w.onresize === null;
    w.dispatchEvent(new Event('resize'));
    w.onresize = () => trace.push('IDL');
    w.dispatchEvent(new Event('resize'));
    const body = document.createElement('body');
    body.setAttribute('onresize', 'return 7');
    const openerAllowed = typeof window.onresize === 'function' && window.onresize() === 7;
    window.onresize = null;
    return JSON.stringify({blocked, openerAllowed, trace});
  } finally { w.close(); }
})()
"#,
        )
        .expect("popup content handler CSP should be document scoped");
    assert_eq!(
        result,
        // CSP blocks the attribute change before activation. A later IDL
        // handler therefore registers after both existing listeners.
        r#"{"blocked":true,"openerAllowed":true,"trace":["before","after","before","after","IDL"]}"#
    );
}

#[test]
fn event_attribute_handlers_use_html_scope_chain_and_report_compile_errors() {
    let mut vm = new_storage_test_vm("https://event-attribute-scopes.test/page.html");

    let result = vm
        .eval(
            r#"
            (() => {
              if (!document.documentElement) {
                document.appendChild(document.createElement("html"));
              }
              if (!document.body) {
                document.documentElement.appendChild(document.createElement("body"));
              }
              document.body.innerHTML = `
                <table><tbody><tr><td id="cell"><img id="cell-inner"></td></tr></tbody></table>
                <form id="owner" onsubmit="return false">
                  <button id="button" type="button"><q id="button-inner"></q></button>
                  <img id="form-image" alt="form image">
                </form>
                <a id="error-inner"></a>
              `;

              const cell = document.getElementById("cell");
              const cellInner = document.getElementById("cell-inner");
              cell.cellOwn = true;
              cellInner.innerOwn = true;
              cell.setAttribute("onclick", `
                globalThis.__cellScope = [
                  typeof cellIndex,
                  typeof domain,
                  typeof print,
                  typeof cellOwn,
                  typeof innerOwn,
                  typeof event
                ];
              `);
              cellInner.click();
              cell.setAttribute(
                "onclick",
                `globalThis.__cellScope.push("updated");`
              );
              cellInner.click();

              const form = document.getElementById("owner");
              const button = document.getElementById("button");
              const buttonInner = document.getElementById("button-inner");
              button.buttonOwn = true;
              form.formOwn = true;
              buttonInner.innerOwn = true;
              button.setAttribute("onclick", `
                globalThis.__formScope = [
                  typeof autofocus,
                  typeof form,
                  typeof encoding,
                  typeof domain,
                  typeof buttonOwn,
                  typeof formOwn,
                  typeof innerOwn,
                  typeof event
                ];
              `);
              buttonInner.click();

              const formImage = document.getElementById("form-image");
              globalThis.elements = "global-elements";
              formImage.setAttribute(
                "onclick",
                `globalThis.__imageFormScope = elements;`
              );
              formImage.click();

              globalThis.__windowScope = null;
              globalThis.__compileErrorEvents = 0;
              document.body.bodyOwn = true;
              document.body.setAttribute("onerror", `
                globalThis.__windowScope = [
                  typeof domain,
                  typeof print,
                  typeof bodyOwn,
                  typeof event
                ];
              `);
              window.addEventListener("error", () => {
                globalThis.__compileErrorEvents++;
              });
              const errorInner = document.getElementById("error-inner");
              errorInner.setAttribute("onclick", "cause a compilation error");
              errorInner.click();

              return JSON.stringify({
                cell: globalThis.__cellScope,
                form: globalThis.__formScope,
                imageForm: globalThis.__imageFormScope === form.elements,
                imageIsNotListed: !Array.from(form.elements).includes(formImage),
                window: globalThis.__windowScope,
                errors: globalThis.__compileErrorEvents,
              });
            })()
            "#,
        )
        .expect("event attribute scope probe should evaluate");

    assert_eq!(
        result,
        r#"{"cell":["number","string","function","boolean","undefined","object","updated"],"form":["boolean","object","string","string","boolean","boolean","undefined","object"],"imageForm":true,"imageIsNotListed":true,"window":["undefined","function","undefined","string"],"errors":1}"#,
    );
}

#[test]
fn body_and_frameset_onerror_handlers_use_window_handler_source_text() {
    let mut vm = new_parsed_test_vm(
        "https://window-event-handler-source-text.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const sourceText = element => {
    element.setAttribute("onerror", "foo");
    return element.onerror.toString();
  };
  const div = document.createElement("div");
  const body = document.createElement("body");
  const frameset = document.createElement("frameset");
  const generic = sourceText(div);
  const disconnectedBody = sourceText(body);
  const disconnectedFrameset = sourceText(frameset);
  document.body.setAttribute("onerror", "foo");

  return JSON.stringify({
    generic,
    disconnectedBody,
    disconnectedFrameset,
    connectedBody: window.onerror.toString(),
    bodyOwnAccessor: Object.hasOwn(HTMLBodyElement.prototype, "onerror"),
    framesetOwnAccessor: Object.hasOwn(HTMLFrameSetElement.prototype, "onerror")
  });
})()
"#,
        )
        .expect("body and frameset error handler source-text probe should evaluate");

    assert_eq!(
        result,
        r#"{"generic":"function onerror(event) {\nfoo\n}","disconnectedBody":"function onerror(event, source, lineno, colno, error) {\nfoo\n}","disconnectedFrameset":"function onerror(event, source, lineno, colno, error) {\nfoo\n}","connectedBody":"function onerror(event, source, lineno, colno, error) {\nfoo\n}","bodyOwnAccessor":true,"framesetOwnAccessor":true}"#,
    );
}

#[test]
fn parser_merging_body_attributes_registers_only_new_handlers_in_order() {
    let mut vm = new_storage_test_vm("https://merged-body-handlers.test/");
    let result = vm.eval(r#"
(() => {
  document.open();
  document.write('<!doctype html><p>implicit body</p>');
  const log = window.mergedHandlers = [];
  window.addEventListener("load", () => log.push("first"));
  document.body.addEventListener("click", () => log.push("click"));
  document.write(`<body onload="mergedHandlers.push('load')" onclick="mergedHandlers.push('inline')">`);
  window.addEventListener("load", () => log.push("last"));
  window.dispatchEvent(new Event("load"));
  document.body.click();
  window.onload = () => log.push("script");
  document.write(`<body onload="mergedHandlers.push('duplicate')" onresize="mergedHandlers.push('resize')">`);
  window.dispatchEvent(new Event("load"));
  window.dispatchEvent(new Event("resize"));
  return log.join(",");
})()
"#).unwrap();
    assert_eq!(
        result,
        "first,load,last,click,inline,first,script,last,resize"
    );
}

#[test]
fn body_and_frameset_window_event_handlers_share_owner_and_content_sources() {
    let mut vm = new_parsed_test_vm(
        "https://body-window-event-handler-owner.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const reflectedGlobalHandlers = [
    "onblur", "onerror", "onfocus", "onload", "onresize", "onscroll"
  ];
  const windowEventHandlers = [
    "onafterprint", "onbeforeprint", "onbeforeunload", "onhashchange",
    "onlanguagechange", "onmessage", "onmessageerror", "onoffline",
    "ononline", "onpagehide", "onpagereveal", "onpageshow", "onpageswap",
    "onpopstate", "onrejectionhandled", "onstorage",
    "onunhandledrejection", "onunload"
  ];
  const nonReflectedGlobalHandlers = [
    "onbeforeinput", "onbeforematch", "oncommand", "oncontextlost",
    "oncontextrestored", "oncuechange", "onformdata",
    "onsecuritypolicyviolation", "onwebkitanimationend",
    "onwebkitanimationiteration", "onwebkitanimationstart",
    "onwebkittransitionend"
  ];
  const handlers = [...reflectedGlobalHandlers, ...windowEventHandlers];
  const body = document.createElement("body");
  const frameset = document.createElement("frameset");

  const idlReflection = handlers.every(name => {
    const handler = () => name;
    window[name] = null;
    body[name] = handler;
    const bodyToWindow = window[name] === handler && frameset[name] === handler;
    window[name] = null;
    frameset[name] = handler;
    const framesetToWindow = window[name] === handler && body[name] === handler;
    window[name] = null;
    return bodyToWindow && framesetToWindow;
  });

  const contentReflection = handlers.every(name => {
    window[name] = null;
    body.setAttribute(name, "return 1");
    const bodyHandler = window[name];
    const bodyReflected =
      typeof bodyHandler === "function" && body[name] === bodyHandler;
    frameset.setAttribute(name, "return 2");
    const framesetHandler = window[name];
    const framesetReflected =
      typeof framesetHandler === "function" &&
      frameset[name] === framesetHandler &&
      framesetHandler !== bodyHandler;
    frameset.removeAttribute(name);
    const removalReflected = window[name] === null && body[name] === null;
    body.removeAttribute(name);
    return bodyReflected && framesetReflected && removalReflected;
  });

  let resizeCurrentTargetIsWindow = false;
  body.onresize = event => {
    resizeCurrentTargetIsWindow = event.currentTarget === window;
  };
  window.dispatchEvent(new Event("resize"));
  window.onresize = null;

  const nonReflectedGlobalHandler = nonReflectedGlobalHandlers.every(name => {
    const handler = () => name;
    window[name] = null;
    body[name] = handler;
    const staysOnBody =
      body[name] === handler && frameset[name] === null && window[name] === null;
    body[name] = null;
    window[name] = handler;
    const staysOnWindow =
      window[name] === handler && body[name] === null && frameset[name] === null;
    window[name] = null;
    return staysOnBody && staysOnWindow;
  });

  const prefixedEventTypes = new Map([
    ["onwebkitanimationend", "webkitAnimationEnd"],
    ["onwebkitanimationiteration", "webkitAnimationIteration"],
    ["onwebkitanimationstart", "webkitAnimationStart"],
    ["onwebkittransitionend", "webkitTransitionEnd"]
  ]);
  globalThis.__prefixedEventAttributeRuns = 0;
  const prefixedEventResults = [...prefixedEventTypes].map(([name, type]) => {
    const element = document.createElement("meta");
    let propertyRuns = 0;
    element[name] = () => { propertyRuns++; };
    const propertyEvent = new Event(type);
    element.dispatchEvent(propertyEvent);
    const attributeRunsBefore = globalThis.__prefixedEventAttributeRuns;
    element.setAttribute(name, "globalThis.__prefixedEventAttributeRuns++");
    const attributeEvent = new Event(type);
    element.dispatchEvent(attributeEvent);
    return [
      name,
      propertyEvent.type,
      attributeEvent.type,
      propertyRuns,
      globalThis.__prefixedEventAttributeRuns - attributeRunsBefore
    ];
  });
  const prefixedEventTypeMapping = prefixedEventResults.every(result =>
    result[3] === 1 && result[4] === 1
  );

  const windowlessDocument = new DOMParser().parseFromString("", "text/html");
  const windowlessBody = windowlessDocument.createElement("body");
  const windowlessFrameset = windowlessDocument.createElement("frameset");
  const windowlessHandlersStayNull = handlers.every(name => {
    const windowHandler = () => name;
    window[name] = windowHandler;
    const initiallyNull =
      windowlessBody[name] === null && windowlessFrameset[name] === null;
    windowlessBody[name] = () => "body";
    windowlessFrameset[name] = () => "frameset";
    const settersIgnored =
      window[name] === windowHandler &&
      windowlessBody[name] === null &&
      windowlessFrameset[name] === null;
    window[name] = null;
    return initiallyNull && settersIgnored;
  });

  return JSON.stringify({
    idlReflection,
    contentReflection,
    resizeCurrentTargetIsWindow,
    nonReflectedGlobalHandler,
    prefixedEventTypeMapping,
    windowlessHandlersStayNull,
    bodyOwnAccessors: handlers.every(name =>
      Object.hasOwn(HTMLBodyElement.prototype, name)
    ),
    framesetOwnAccessors: handlers.every(name =>
      Object.hasOwn(HTMLFrameSetElement.prototype, name)
    )
  });
})()
"#,
        )
        .expect("body and frameset Window event handler owner probe should evaluate");

    assert_eq!(
        result,
        r#"{"idlReflection":true,"contentReflection":true,"resizeCurrentTargetIsWindow":true,"nonReflectedGlobalHandler":true,"prefixedEventTypeMapping":true,"windowlessHandlersStayNull":true,"bodyOwnAccessors":true,"framesetOwnAccessors":true}"#,
    );
}

#[test]
fn child_frameset_event_handler_property_reflects_on_its_window() {
    let mut vm = new_parsed_test_vm(
        "https://child-frameset-window-handler.test/",
        "<!doctype html><iframe id='child'></iframe>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.getElementById("child");
  const childWindow = frame.contentWindow;
  const childDocument = frame.contentDocument;
  const frameset = childDocument.createElement("frameset");
  childDocument.documentElement.replaceChild(frameset, childDocument.body);
  const errorCalls = [];
  const errorHandler = function (...args) {
    errorCalls.push([
      args.length,
      this === childWindow,
      args[0],
      args[1],
      args[2],
      args[3],
      args[4]
    ]);
    return true;
  };
  frameset.onerror = errorHandler;
  const reflectedErrorHandler =
    frameset.onerror === errorHandler && childWindow.onerror === errorHandler;
  const error = new ErrorEvent("error", {
    bubbles: true,
    cancelable: true,
    message: "message",
    filename: "source",
    lineno: 3,
    colno: 4,
    error: "reason"
  });
  frameset.dispatchEvent(error);

  const ordinaryCalls = [];
  const ordinaryHandler = function (...args) {
    ordinaryCalls.push([args.length, this === childWindow, args[0].type]);
    return true;
  };
  frameset.onerror = ordinaryHandler;
  const reflectedOrdinaryHandler =
    frameset.onerror === ordinaryHandler && childWindow.onerror === ordinaryHandler;
  const ordinary = new Event("error", { bubbles: true, cancelable: true });
  frameset.dispatchEvent(ordinary);

  return JSON.stringify({
    reflectedErrorHandler,
    reflectedOrdinaryHandler,
    mainWindowUntouched: window.onerror === null,
    errorCalls,
    errorDefaultPrevented: error.defaultPrevented,
    ordinaryCalls,
    ordinaryDefaultPrevented: ordinary.defaultPrevented
  });
})()
"#,
        )
        .expect("child frameset Window event handler probe should evaluate");

    assert_eq!(
        result,
        r#"{"reflectedErrorHandler":true,"reflectedOrdinaryHandler":true,"mainWindowUntouched":true,"errorCalls":[[5,true,"message","source",3,4,"reason"]],"errorDefaultPrevented":true,"ordinaryCalls":[[1,true,"error"]],"ordinaryDefaultPrevented":false}"#,
    );
}

#[test]
fn inline_event_handlers_retain_listener_registration_order() {
    let mut vm = new_parsed_test_vm(
        "https://inline-event-handler-order.test/",
        "<!doctype html><html><head></head><body><div id=parsed onclick=\"this.order.push('HANDLER')\"></div></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const invalidForced = [];
  const forced = document.createElement("div");
  forced.order = invalidForced;
  forced.addEventListener("click", () => invalidForced.push("ONE"));
  forced.setAttribute("onclick", "window.open(");
  forced.addEventListener("click", () => invalidForced.push("THREE"));
  void forced.onclick;
  forced.setAttribute("onclick", "this.order.push('TWO')");
  forced.dispatchEvent(new Event("click"));

  const invalidDispatched = [];
  const dispatched = document.createElement("div");
  dispatched.order = invalidDispatched;
  dispatched.addEventListener("click", () => invalidDispatched.push("ONE"));
  dispatched.setAttribute("onclick", "window.open(");
  dispatched.addEventListener("click", () => invalidDispatched.push("THREE"));
  dispatched.dispatchEvent(new Event("click"));
  dispatched.setAttribute("onclick", "this.order.push('TWO')");
  dispatched.dispatchEvent(new Event("click"));

  const property = [];
  const propertyTarget = document.createElement("div");
  propertyTarget.addEventListener("click", () => property.push("ONE"));
  propertyTarget.onclick = () => property.push("OLD");
  propertyTarget.addEventListener("click", () => property.push("THREE"));
  propertyTarget.onclick = () => property.push("TWO");
  propertyTarget.dispatchEvent(new Event("click"));
  const propertyReplacement = property.splice(0);
  propertyTarget.onclick = null;
  propertyTarget.onclick = () => property.push("RE-ADDED");
  propertyTarget.dispatchEvent(new Event("click"));

  const removedAttribute = [];
  const attributeTarget = document.createElement("div");
  attributeTarget.order = removedAttribute;
  attributeTarget.addEventListener("click", () => removedAttribute.push("ONE"));
  attributeTarget.setAttribute("onclick", "this.order.push('OLD')");
  attributeTarget.addEventListener("click", () => removedAttribute.push("THREE"));
  attributeTarget.removeAttribute("onclick");
  attributeTarget.setAttribute("onclick", "this.order.push('RE-ADDED')");
  attributeTarget.dispatchEvent(new Event("click"));

  const capture = [];
  const captureTarget = document.createElement("div");
  captureTarget.onclick = () => capture.push("HANDLER");
  captureTarget.addEventListener("click", event => {
    capture.push("CAPTURE");
    event.stopPropagation();
  }, true);
  captureTarget.addEventListener("click", () => capture.push("CAPTURE-2"), true);
  captureTarget.addEventListener("click", () => capture.push("THREE"));
  captureTarget.dispatchEvent(new Event("click"));

  const parsed = [];
  const parsedTarget = document.getElementById("parsed");
  parsedTarget.order = parsed;
  parsedTarget.addEventListener("click", () => parsed.push("LISTENER"));
  parsedTarget.dispatchEvent(new Event("click"));

  const bubbling = [];
  const parent = document.createElement("div");
  const child = parent.appendChild(document.createElement("span"));
  parent.order = bubbling;
  parent.addEventListener("click", () => bubbling.push("ONE"));
  parent.setAttribute("onclick", "this.order.push('TWO')");
  parent.addEventListener("click", () => bubbling.push("THREE"));
  child.dispatchEvent(new Event("click", { bubbles: true }));

  return JSON.stringify({
    invalidForced,
    invalidDispatched,
    propertyReplacement,
    propertyReadded: property,
    removedAttribute,
    capture,
    parsed,
    bubbling
  });
})()
"#,
        )
        .expect("inline event handler ordering probe should evaluate");

    assert_eq!(
        result,
        r#"{"invalidForced":["ONE","TWO","THREE"],"invalidDispatched":["ONE","THREE","ONE","TWO","THREE"],"propertyReplacement":["ONE","TWO","THREE"],"propertyReadded":["ONE","THREE","RE-ADDED"],"removedAttribute":["ONE","THREE","RE-ADDED"],"capture":["CAPTURE","CAPTURE-2"],"parsed":["HANDLER","LISTENER"],"bubbling":["ONE","TWO","THREE"]}"#,
    );
}

#[test]
fn window_reflecting_handlers_share_listener_registration_order() {
    let mut vm = new_parsed_test_vm(
        "https://window-event-handler-order.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__bodyErrorOrder = [];
  window.addEventListener("error", () => __bodyErrorOrder.push("ONE"));
  document.body.setAttribute("onerror", "__bodyErrorOrder.push('TWO'); return true");
  window.addEventListener("error", () => __bodyErrorOrder.push("THREE"));
  window.dispatchEvent(new ErrorEvent("error"));

  globalThis.__bodyLoadOrder = [];
  window.addEventListener("load", () => __bodyLoadOrder.push("ONE"));
  document.body.setAttribute("onload", "__bodyLoadOrder.push('TWO')");
  window.addEventListener("load", () => __bodyLoadOrder.push("THREE"));
  window.dispatchEvent(new Event("load"));

  globalThis.__bodyMessageErrorOrder = [];
  window.addEventListener("messageerror", () => __bodyMessageErrorOrder.push("ONE"));
  document.body.setAttribute(
    "onmessageerror",
    "__bodyMessageErrorOrder.push('TWO')"
  );
  window.addEventListener("messageerror", () => __bodyMessageErrorOrder.push("THREE"));
  window.dispatchEvent(new Event("messageerror"));

  const rejectionOrder = [];
  window.addEventListener("unhandledrejection", () => rejectionOrder.push("ONE"));
  window.onunhandledrejection = () => rejectionOrder.push("TWO");
  window.addEventListener("unhandledrejection", () => rejectionOrder.push("THREE"));
  const promise = Promise.resolve();
  window.dispatchEvent(new PromiseRejectionEvent("unhandledrejection", { promise }));

  return JSON.stringify({
    bodyError: __bodyErrorOrder,
    bodyLoad: __bodyLoadOrder,
    bodyMessageError: __bodyMessageErrorOrder,
    rejection: rejectionOrder
  });
})()
"#,
        )
        .expect("window-reflecting event handler ordering probe should evaluate");

    assert_eq!(
        result,
        r#"{"bodyError":["ONE","TWO","THREE"],"bodyLoad":["ONE","TWO","THREE"],"bodyMessageError":["ONE","TWO","THREE"],"rejection":["ONE","TWO","THREE"]}"#,
    );
}

#[test]
fn window_document_and_shadow_handlers_share_listener_registration_order() {
    let mut vm = new_parsed_test_vm(
        "https://event-handler-owner-order.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const windowOrder = [];
  window.addEventListener("message", () => windowOrder.push("ONE"));
  window.onmessage = () => windowOrder.push("TWO");
  window.addEventListener("message", () => windowOrder.push("THREE"));
  window.dispatchEvent(new MessageEvent("message"));

  const documentOrder = {};
  for (const type of ["readystatechange", "visibilitychange"]) {
    const order = documentOrder[type] = [];
    document.addEventListener(type, () => order.push("ONE"));
    document[`on${type}`] = () => order.push("TWO");
    document.addEventListener(type, () => order.push("THREE"));
    document.dispatchEvent(new Event(type));
  }

  const shadowOrder = [];
  const shadow = document.createElement("div").attachShadow({ mode: "open" });
  shadow.addEventListener("slotchange", () => shadowOrder.push("ONE"));
  shadow.onslotchange = () => shadowOrder.push("TWO");
  shadow.addEventListener("slotchange", () => shadowOrder.push("THREE"));
  shadow.dispatchEvent(new Event("slotchange"));

  let customExpandoCalled = false;
  const customTarget = document.createElement("div");
  customTarget.onmolicustom = () => { customExpandoCalled = true; };
  customTarget.dispatchEvent(new Event("molicustom"));

  return JSON.stringify({
    window: windowOrder,
    document: documentOrder,
    shadow: shadowOrder,
    customExpandoCalled
  });
})()
"#,
        )
        .expect("event handler owner ordering probe should evaluate");

    assert_eq!(
        result,
        r#"{"window":["ONE","TWO","THREE"],"document":{"readystatechange":["ONE","TWO","THREE"],"visibilitychange":["ONE","TWO","THREE"]},"shadow":["ONE","TWO","THREE"],"customExpandoCalled":false}"#,
    );
}

#[test]
fn parser_inserted_frameset_window_event_handlers_reflect_on_window() {
    let mut vm = new_storage_test_vm("https://parser-frameset-window-handlers.test/");

    let result = vm
        .eval(
            r#"
(() => {
  window.onload = null;
  window.onerror = null;
  document.open();
  document.write(`
    <!doctype html>
    <html>
      <head></head>
      <frameset
        onload="globalThis.__parserFramesetLoad = this === window"
        onerror="globalThis.__parserFramesetError = [event, source, lineno, colno, error.message].join('|')"
      ></frameset>
    </html>
  `);
  document.close();

  const frameset = document.querySelector("frameset");
  const loadHandler = frameset.onload;
  const errorHandler = window.onerror;
  const beforeInvocation = [
    typeof loadHandler,
    typeof errorHandler,
    window.onload === loadHandler,
    frameset.onerror === errorHandler
  ];
  loadHandler.call(window, new Event("load"));
  errorHandler.call(window, "message", "source", 3, 4, new Error("error"));
  return JSON.stringify({
    beforeInvocation,
    loadResult: globalThis.__parserFramesetLoad,
    errorResult: globalThis.__parserFramesetError
  });
})()
"#,
        )
        .expect("parser-inserted frameset Window handler probe should evaluate");

    assert_eq!(
        result,
        r#"{"beforeInvocation":["function","function",true,true],"loadResult":true,"errorResult":"message|source|3|4|error"}"#,
    );
}

mod node_compilation;

#[test]
fn native_wheel_event_delta_accessors() {
    let mut vm = new_storage_test_vm("https://event-accessors.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const get = Object.getOwnPropertyDescriptor(WheelEvent.prototype, 'deltaY').get;
  const event = new WheelEvent('wheel', {deltaY: 7});
  let rejected = false;
  try { get.call({}); } catch (error) { rejected = error instanceof TypeError; }
  return String(get.call(event) === 7 && rejected);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn added_window_and_dom_handler_properties_share_native_registration() {
    let mut vm = new_parsed_test_vm(
        "https://native-handler-surface.test/",
        "<body><iframe id=child></iframe></body>",
    );
    assert_eq!(
        vm.eval(include_str!("event_handlers/native_surface_split.js"))
            .unwrap(),
        "true"
    );
}

#[test]
fn window_event_handler_accessors_keep_realm_local_identity_and_descriptors() {
    let mut vm = new_parsed_test_vm(
        "https://window-handlers.test/",
        "<body><iframe id=child></iframe></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.getElementById("child").contentWindow;
  for (const win of [window, child]) {
    const keys = Object.getOwnPropertyNames(win);
    if (!(keys.indexOf("onabort") < keys.indexOf("onclick") &&
          keys.indexOf("onclick") < keys.indexOf("onwheel"))) return "handler order";
    for (const [owner, name] of [
      [win.Document, "onvisibilitychange"],
      [win.HTMLElement, "oncontentvisibilityautostatechange"],
      [win.SVGElement, "onclick"],
      [win.ShadowRoot, "onslotchange"],
    ]) {
      const {get, set} = Object.getOwnPropertyDescriptor(owner.prototype, name);
      if (get.name !== "get " + name || set.name !== "set " + name ||
          get.length !== 0 || set.length !== 1 ||
          Object.getPrototypeOf(get) !== win.Function.prototype ||
          Object.getPrototypeOf(set) !== win.Function.prototype) return name + ": prototype";
    }
  }
  for (const name of ["onclick", "ondevicemotion", "ondeviceorientation",
                      "ondeviceorientationabsolute", "onpointerrawupdate"]) {
    const descriptor = win => Object.getOwnPropertyDescriptor(win, name);
    const parentDesc = descriptor(window);
    const childDesc = descriptor(child);
    for (const win of [window, child]) {
      const {get, set, enumerable, configurable} = descriptor(win);
      if (!enumerable || !configurable || get.name !== "get " + name ||
          set.name !== "set " + name || get.length !== 0 || set.length !== 1 ||
          "prototype" in get || "prototype" in set) return name + ": descriptor";
      if (get !== descriptor(win).get || set !== descriptor(win).set ||
          Object.getPrototypeOf(get) !== win.Function.prototype ||
          Object.getPrototypeOf(set) !== win.Function.prototype) return name + ": realm";
    }
    if (parentDesc.get === childDesc.get || parentDesc.set === childDesc.set)
      return name + ": shared function";
    const handler = () => {};
    childDesc.set.call(child, handler);
    if (childDesc.get.call(child) !== handler || window[name] !== null) return name + ": target";
    try { parentDesc.get.call({}); return name + ": receiver"; }
    catch (error) { if (!(error instanceof TypeError)) return name + ": exception"; }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn device_window_handler_properties_follow_secure_context_exposure() {
    for url in [
        "https://native-device-handler.test/",
        "http://native-device-handler.test/",
    ] {
        let mut vm = new_parsed_test_vm(url, "<body><iframe id=child></iframe></body>");
        assert_eq!(
            vm.eval(include_str!("event_handlers/native_secure_split.js"))
                .unwrap(),
            "true",
            "{url}"
        );
    }
}

#[test]
fn pointer_raw_update_handler_properties_follow_secure_context_exposure() {
    for (url, secure_context) in [
        ("http://native-pointer-raw-update.test/", false),
        ("https://native-pointer-raw-update.test/", true),
        ("http://localhost/pointer-raw-update", true),
        ("http://127.0.0.1/pointer-raw-update", true),
    ] {
        let mut vm = new_parsed_test_vm(url, "<body><iframe id=child></iframe></body>");
        let script = format!(
            "{}({secure_context})",
            include_str!("event_handlers/pointer_raw_update_secure_split.js")
        );
        assert_eq!(vm.eval(&script).unwrap(), "true", "{url}");
    }
}

#[test]
fn native_pointer_event_field_accessors() {
    let mut vm = new_storage_test_vm("https://event-accessors.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const get = Object.getOwnPropertyDescriptor(PointerEvent.prototype, 'pointerId').get;
  const event = new PointerEvent('pointermove', {pointerId: 7});
  let rejected = false;
  try { get.call({}); } catch (error) { rejected = error instanceof TypeError; }
  return String(get.call(event) === 7 && rejected);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn child_window_onerror_return_values_use_native_cancellation() {
    let mut vm = new_parsed_test_vm(
        "https://child-window-handler-return.test/",
        "<!doctype html><iframe id='child'></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.getElementById("child").contentWindow;
  const rows = [];
  child.onerror = function (...args) {
    rows.push([this === child, args.length, args[0]]);
    return true;
  };
  const error = new child.ErrorEvent("error", {cancelable: true, message: "failure"});
  const errorAllowed = child.dispatchEvent(error);
  child.onerror = function (event) {
    rows.push([this === child, arguments.length, event.type]);
    return false;
  };
  const ordinary = new child.Event("error", {cancelable: true});
  const ordinaryAllowed = child.dispatchEvent(ordinary);
  const noncancelable = new child.Event("error");
  const noncancelableAllowed = child.dispatchEvent(noncancelable);
  return JSON.stringify({rows, errorAllowed, errorPrevented:error.defaultPrevented,
    ordinaryAllowed, ordinaryPrevented:ordinary.defaultPrevented,
    noncancelableAllowed, noncancelablePrevented:noncancelable.defaultPrevented,
    topUntouched: window.onerror === null});
})()
"#,
        )
        .expect("child Window handler return should evaluate");
    assert_eq!(
        result,
        r#"{"rows":[[true,5,"failure"],[true,1,"error"],[true,1,"error"]],"errorAllowed":false,"errorPrevented":true,"ordinaryAllowed":false,"ordinaryPrevented":true,"noncancelableAllowed":true,"noncancelablePrevented":false,"topUntouched":true}"#
    );
}

#[test]
fn replacing_document_handlers_preserves_registered_listeners() {
    let mut vm = new_parsed_test_vm(
        "https://event-handler-owner-order.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  return JSON.stringify(['readystatechange', 'visibilitychange'].map(type => {
    const calls = [];
    document.addEventListener(type, () => calls.push('first'));
    document[`on${type}`] = () => calls.push('original');
    document.addEventListener(type, () => calls.push('last'));
    document[`on${type}`] = () => calls.push('replacement');
    document.dispatchEvent(new Event(type));
    const replaced = calls.splice(0).sort();
    document[`on${type}`] = null;
    document.dispatchEvent(new Event(type));
    return [replaced, calls];
  }));
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[["first","last","replacement"],["first","last"]],[["first","last","replacement"],["first","last"]]]"#
    );
}

#[test]
fn selection_handlers_respect_windowless_scripting_state() {
    let mut vm = new_storage_html_test_vm("https://selectstart-windowless.test/");
    let result = vm.eval(r#"
        (() => {
            const detached = document.implementation.createHTMLDocument('');
            for (const d of [document, detached]) {
              for (const [namespace, tag] of [
                ['http://www.w3.org/1999/xhtml', 'div'],
                ['http://www.w3.org/2000/svg', 'svg'],
                ['http://www.w3.org/1998/Math/MathML', 'math']
              ]) {
                const element = d.createElementNS(namespace, tag);
                if (tag === 'math' && !(element instanceof MathMLElement)) throw new Error('MathML interface');
                element.setAttribute('onselectstart', 'this.setAttribute("called", event.type); return false');
                if (d === detached) {
                  if (element.onselectstart !== null ||
                      !element.dispatchEvent(new Event('selectstart', {cancelable:true})) ||
                      element.hasAttribute('called')) throw new Error(tag + ': windowless content handler');
                  element.onselectstart = function(event) {
                    this.setAttribute('called', event.type);
                    return false;
                  };
                }
                const event = new Event('selectstart', {cancelable:true});
                if (element.dispatchEvent(event) !== false ||
                    element.getAttribute('called') !== 'selectstart' ||
                    typeof element.onselectstart !== 'function') throw new Error(tag + ': dispatch');
                element.removeAttribute('onselectstart');
                if (element.onselectstart !== null ||
                    !element.dispatchEvent(new Event('selectstart', {cancelable:true}))) throw new Error(tag + ': removed');
              }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn gamepad_handler_replacement_retains_position_until_removed() {
    let mut vm = new_storage_html_test_vm("https://gamepad-listener-order.test/");
    let result = vm.eval(r#"
        (() => {
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            for (const w of [window, frame.contentWindow]) {
                for (const type of ['gamepadconnected', 'gamepaddisconnected']) {
                    const key = 'on' + type;
                    const calls = [];
                    const before = () => calls.push('before');
                    const after = () => calls.push('after');
                    const handler = function (event) {
                        calls.push(this === w && event.currentTarget === w ? 'handler' : 'wrong window');
                        return false;
                    };
                    w.addEventListener(type, before);
                    w[key] = () => calls.push('replaced');
                    w.addEventListener(type, after);
                    w[key] = handler;
                    if (w[key] !== handler || (w !== window && window[key] !== null)) return key + ' owner';
                    const dispatch = () => w.dispatchEvent(new w.Event(type, {cancelable: true}));
                    if (dispatch() || calls.join() !== 'before,handler,after') return key + ' replace ' + calls;
                    calls.length = 0;
                    w[key] = null;
                    if (!dispatch() || calls.join() !== 'before,after') return key + ' clear ' + calls;
                    calls.length = 0;
                    w[key] = handler;
                    if (dispatch() || calls.join() !== 'before,after,handler') return key + ' reinstall ' + calls;
                    w[key] = null;
                    w.removeEventListener(type, before);
                    w.removeEventListener(type, after);
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}
