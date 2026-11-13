use super::*;
use crate::util::v8str;
use moli_webapi_declare::WebApiObject;

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn synchronous_xhr_excludes_native_wait_from_watchdog_but_keeps_js_bounded() {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                assert!(head.len() < 8192);
                head.push(stream.read_u8().await.unwrap());
            }
            assert!(head.starts_with(b"GET /slow HTTP/1.1\r\n"));
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\nnative-response")
                .await
                .unwrap();
        }
    });
    let mut vm = new_storage_test_vm(&format!("{origin}/"));
    let _budget = V8ExecutionWatchdog::override_timeout_for_test(
        V8ExecutionWatchdogKind::ScriptTurn,
        std::time::Duration::from_millis(300),
    );
    assert_eq!(
        vm.eval(
            r#"
function request() {
  const xhr = new XMLHttpRequest();
  xhr.open('GET', '/slow', false);
  xhr.send();
  return xhr.status + ':' + xhr.responseText;
}
request()
"#
        )
        .expect("native network waiting must not terminate the JavaScript function"),
        "200:native-response"
    );
    let error = vm
        .exec(
            r#"
globalThis.nativeWaitFinished = false;
request();
nativeWaitFinished = true;
for (;;) {}
"#,
            None,
        )
        .expect_err("author JavaScript must remain bounded after native waiting");
    assert!(
        error.to_string().contains("script execution exceeded"),
        "{error}"
    );
    assert_eq!(vm.eval("String(nativeWaitFinished)").unwrap(), "true");
    assert_eq!(vm.eval("String(1 + 1)").unwrap(), "2");
    server.await.unwrap();
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct PendingBodyOwnerProbeDeclaration {}

#[derive(WebApiObject)]
#[webapi(plain)]
struct StreamingXhrProbeDeclaration {}

fn pending_body_owner_probe<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    PendingBodyOwnerProbeDeclaration::new()
        .bind(scope)
        .expect("pending body owner probe declaration should bind")
}

fn streaming_xhr_probe<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    StreamingXhrProbeDeclaration::new()
        .bind(scope)
        .expect("streaming xhr probe declaration should bind")
}

#[tokio::test(flavor = "current_thread")]
async fn same_origin_window_fetch_and_xhr_post_send_origin_on_wire() {
    let server = StaticHttpServer::spawn(2).await;
    let base_url = server.base_url();
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_page_task_executor_test_vm_with_loader(
        base_url
            .join("page.html")
            .expect("page fixture URL")
            .as_str(),
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__sameOriginPostOriginProbe = "pending";
  const xhrRequest = new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", "xhr-origin");
    xhr.onload = () => resolve(xhr.responseText);
    xhr.onerror = () => reject(new Error("XHR failed"));
    xhr.send("xhr-body");
  });
  Promise.all([
    fetch("fetch-origin", {method: "POST", body: "fetch-body"}).then(response => response.text()),
    xhrRequest
  ]).then(
    () => { globalThis.__sameOriginPostOriginProbe = "done"; },
    error => { globalThis.__sameOriginPostOriginProbe = `error:${error && error.message}`; }
  );
  return "started";
})()
"#,
    )
    .expect("same-origin POST probe should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__sameOriginPostOriginProbe)",
        "done",
        "same-origin Fetch/XHR Origin wire probe",
    )
    .await;

    let expected_origin = base_url.origin().ascii_serialization();
    let mut requests = server.finish().await;
    requests.sort_by(|left, right| left.target.cmp(&right.target));
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.method, "POST", "{}", request.target);
        assert_eq!(
            request.header_value("origin"),
            Some(expected_origin.as_str()),
            "{}",
            request.target
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn window_xhr_open_freezes_base_url_and_applies_url_credentials() {
    let server = StaticHttpServer::spawn_with_raw_responder(2, |index, _| {
        if index == 0 {
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"xhr\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        } else {
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        }
    }).await;
    let base_url = server.base_url();
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_page_task_executor_test_vm_with_loader(
        base_url
            .join("page.html")
            .expect("page fixture URL")
            .as_str(),
        &loader,
    );
    let first_base = base_url.join("first/").expect("first base URL");
    let second_base = base_url.join("second/").expect("second base URL");

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__xhrOpenUrlProbe = "pending";
  const base = document.createElement("base");
  base.href = {};
  document.head.append(base);
  const xhr = new XMLHttpRequest();
  xhr.open("GET", "resource", true, "alice", "secret");
  base.href = {};
  xhr.onload = () => {{ globalThis.__xhrOpenUrlProbe = "done"; }};
  xhr.onerror = () => {{ globalThis.__xhrOpenUrlProbe = "error"; }};
  xhr.send();
  return "started";
}})()
"#,
        serde_json::to_string(first_base.as_str()).expect("serialize first base URL"),
        serde_json::to_string(second_base.as_str()).expect("serialize second base URL"),
    ))
    .expect("XHR open URL probe should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__xhrOpenUrlProbe)",
        "done",
        "XHR open URL probe",
    )
    .await;

    let requests = server.finish().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/first/resource");
    assert_eq!(requests[0].header_value("authorization"), None);
    assert_eq!(requests[1].target, "/first/resource");
    assert_eq!(
        requests[1].header_value("authorization"),
        Some("Basic YWxpY2U6c2VjcmV0")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn asynchronous_window_xhr_records_resource_timing_with_xmlhttprequest_initiator() {
    let server = StaticHttpServer::spawn(1).await;
    let base_url = server.base_url();
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_page_task_executor_test_vm_with_loader(
        base_url
            .join("page.html")
            .expect("page fixture URL")
            .as_str(),
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__xhrResourceTimingProbe = "pending";
  const xhr = new XMLHttpRequest();
  xhr.open("GET", "xhr-resource");
  xhr.onload = () => { globalThis.__xhrResourceTimingProbe = "done"; };
  xhr.onerror = () => { globalThis.__xhrResourceTimingProbe = "error"; };
  xhr.send();
  return "started";
})()
"#,
    )
    .expect("XHR resource timing probe should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__xhrResourceTimingProbe)",
        "done",
        "XHR resource timing probe",
    )
    .await;

    let entry = vm
        .eval(
            r#"
(() => {
  const url = new URL("xhr-resource", location.href).href;
  const entries = performance.getEntriesByName(url, "resource");
  return JSON.stringify(entries.map(entry => ({
    name: entry.name,
    initiatorType: entry.initiatorType,
    isResourceTiming: entry instanceof PerformanceResourceTiming
  })));
})()
"#,
        )
        .expect("XHR resource timing entry should be readable");
    assert_eq!(
        entry,
        format!(
            r#"[{{"name":"{}","initiatorType":"xmlhttprequest","isResourceTiming":true}}]"#,
            base_url.join("xhr-resource").expect("XHR resource URL")
        )
    );

    let requests = server.finish().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/xhr-resource");
}

fn pending_fetch_continuation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    host: &crate::native_bridge::PageScriptHost,
    request_url: &Url,
) -> crate::types::PendingSubresourceContinuation {
    let dispatch_scope = crate::native_bridge::OwnerDispatchScope::Top;
    crate::types::PendingSubresourceContinuation::Fetch(
        crate::types::PendingWindowFetchContinuation::new(
            v8::Global::new(scope, resolver),
            crate::context_bootstrap::FetchResourceTiming::capture(
                scope,
                &host.document_url().into(),
            ),
            request_url.clone(),
            false,
            moli_fetch::RequestCacheMode::Default,
            crate::document_runtime::DocumentConnectPolicySnapshot::from_policy_container(
                &crate::document_runtime::DocumentPolicyContainer::default(),
            ),
            crate::network_host::capture_window_csp_report_request_context(
                scope,
                host,
                dispatch_scope,
            )
            .expect("test Fetch should capture its CSP report context"),
            moli_fetch::RequestRedirectMode::Follow,
            String::new(),
        ),
    )
}

#[test]
fn xml_http_request_surface_exposes_chromium_like_upload_and_accessor_shape() {
    let mut vm = new_storage_test_vm("https://xhr-surface-shape.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  const xhrProto = XMLHttpRequest.prototype;
  const xhrEventTargetProto = XMLHttpRequestEventTarget.prototype;
  const uploadDesc = Object.getOwnPropertyDescriptor(xhrProto, 'upload');
  const responseURLDesc = Object.getOwnPropertyDescriptor(xhrProto, 'responseURL');
  const onloadDesc = Object.getOwnPropertyDescriptor(xhrEventTargetProto, 'onload');
  const protoKeys = Object.getOwnPropertyNames(xhrProto);
  return [
    typeof XMLHttpRequest,
    typeof XMLHttpRequestEventTarget,
    typeof XMLHttpRequestUpload,
    Object.getPrototypeOf(xhrProto) === xhrEventTargetProto,
    Object.getPrototypeOf(XMLHttpRequestUpload.prototype) === xhrEventTargetProto,
    Object.keys(xhr).length,
    Object.getOwnPropertyNames(xhr).length,
    protoKeys.includes('upload'),
    protoKeys.includes('responseURL'),
    protoKeys.includes('readyState'),
    !protoKeys.includes('onload'),
    xhr.responseURL === '',
    xhr.readyState === 0,
    xhr.status === 0,
    typeof xhr.upload,
    Object.prototype.toString.call(xhr.upload),
    xhr.upload.constructor.name,
    xhr.upload instanceof EventTarget,
    !!uploadDesc,
    uploadDesc.enumerable,
    uploadDesc.configurable,
    typeof uploadDesc.get,
    uploadDesc.set === undefined,
    !!responseURLDesc,
    responseURLDesc.enumerable,
    responseURLDesc.configurable,
    typeof responseURLDesc.get,
    responseURLDesc.set === undefined,
    !!onloadDesc,
    onloadDesc.enumerable,
    onloadDesc.configurable,
    typeof onloadDesc.get,
    typeof onloadDesc.set
  ].join('|');
})()
"#,
        )
        .expect("xhr surface probe should run");

    assert_eq!(
        result,
        "function|function|function|true|true|0|0|true|true|true|true|true|true|true|object|[object XMLHttpRequestUpload]|XMLHttpRequestUpload|true|true|true|true|function|true|true|true|true|function|true|true|true|true|function|function"
    );
}

#[test]
fn xml_http_request_constants_are_declared_on_constructor_and_prototype() {
    let mut vm = new_storage_test_vm("https://xhr-constants-declared.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const constants = [
    ["UNSENT", 0],
    ["OPENED", 1],
    ["HEADERS_RECEIVED", 2],
    ["LOADING", 3],
    ["DONE", 4]
  ];
  const descriptorShape = (owner, name, expected) => {
    const descriptor = Object.getOwnPropertyDescriptor(owner, name);
    return [
      name,
      descriptor && descriptor.value,
      descriptor && descriptor.value === expected,
      descriptor && descriptor.enumerable,
      descriptor && descriptor.writable,
      descriptor && descriptor.configurable
    ].join(":");
  };
  const xhr = new XMLHttpRequest();
  return JSON.stringify({
    constructor: constants.map(([name, value]) =>
      descriptorShape(XMLHttpRequest, name, value)
    ),
    prototype: constants.map(([name, value]) =>
      descriptorShape(XMLHttpRequest.prototype, name, value)
    ),
    instanceOwn: constants
      .map(([name]) => name)
      .filter(name => Object.prototype.hasOwnProperty.call(xhr, name)),
    keysContainConstants: Object.keys(XMLHttpRequest).some(name =>
      constants.some(([constant]) => constant === name)
    ) || Object.keys(XMLHttpRequest.prototype).some(name =>
      constants.some(([constant]) => constant === name)
    ),
    initialStateMatchesUnsent: xhr.readyState === XMLHttpRequest.UNSENT
  });
})()
"#,
        )
        .expect("XMLHttpRequest constants descriptor probe should evaluate");

    assert_eq!(
        result,
        r#"{"constructor":["UNSENT:0:true:true:false:false","OPENED:1:true:true:false:false","HEADERS_RECEIVED:2:true:true:false:false","LOADING:3:true:true:false:false","DONE:4:true:true:false:false"],"prototype":["UNSENT:0:true:true:false:false","OPENED:1:true:true:false:false","HEADERS_RECEIVED:2:true:true:false:false","LOADING:3:true:true:false:false","DONE:4:true:true:false:false"],"instanceOwn":[],"keysContainConstants":true,"initialStateMatchesUnsent":true}"#
    );
}

#[test]
fn xml_http_request_accessors_keep_instance_surface_clean() {
    let mut vm = new_storage_test_vm("https://xhr-accessor-state.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  const firstUpload = xhr.upload;
  const secondUpload = xhr.upload;
  xhr.responseType = 'json';
  let invalid = 'missing';
  try {
    xhr.responseType = 'JSON';
    invalid = `ignored:${xhr.responseType}`;
  } catch (error) {
    invalid = `${error && error.name}:${xhr.responseType}`;
  }
  xhr.timeout = 250;
  xhr.withCredentials = true;
  xhr.onreadystatechange = () => 'ready';
  xhr.onload = () => 'load';
  return [
    firstUpload === secondUpload,
    xhr.responseType,
    invalid,
    xhr.timeout,
    xhr.withCredentials,
    typeof xhr.onreadystatechange,
    typeof xhr.onload,
    Object.keys(xhr).length,
    Object.getOwnPropertyNames(xhr).length,
    Object.getOwnPropertyNames(XMLHttpRequest.prototype).includes('responseType'),
    Object.getOwnPropertyNames(XMLHttpRequestEventTarget.prototype).includes('onload')
  ].join('|');
})()
"#,
        )
        .expect("xhr accessor state probe should run");

    assert_eq!(
        result,
        "true|json|ignored:json|250|true|function|function|0|0|true|true"
    );
}

#[test]
fn xml_http_request_rejects_timeouts_for_synchronous_document_requests() {
    let mut vm = new_storage_test_vm("https://xhr-sync-timeout.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const exceptionShape = callback => {
    try {
      callback();
      return "no-throw";
    } catch (error) {
      return {
        name: error.name,
        code: error.code,
        isDomException: error instanceof DOMException,
        message: error.message
      };
    }
  };

  let conversionCalls = 0;
  const afterOpen = new XMLHttpRequest();
  afterOpen.open("GET", "/after-open", false);
  const afterOpenError = exceptionShape(() => {
    afterOpen.timeout = {
      valueOf() {
        conversionCalls += 1;
        return 25;
      }
    };
  });
  const zeroError = exceptionShape(() => { afterOpen.timeout = 0; });

  const beforeOpen = new XMLHttpRequest();
  beforeOpen.timeout = 25;
  const beforeOpenError = exceptionShape(() => {
    beforeOpen.open("GET", "/before-open", false);
  });

  const asynchronous = new XMLHttpRequest();
  asynchronous.open("GET", "/async", true);
  asynchronous.timeout = 30;

  return JSON.stringify({
    afterOpenError,
    zeroError,
    conversionCalls,
    afterOpenTimeout: afterOpen.timeout,
    beforeOpenError,
    beforeOpenReadyState: beforeOpen.readyState,
    beforeOpenTimeout: beforeOpen.timeout,
    asynchronousTimeout: asynchronous.timeout
  });
})()
"#,
        )
        .expect("synchronous document XHR timeout probe should run");

    assert_eq!(
        result,
        r#"{"afterOpenError":{"name":"InvalidAccessError","code":15,"isDomException":true,"message":"Failed to set the 'timeout' property on 'XMLHttpRequest': Timeouts cannot be set for synchronous requests made from a document."},"zeroError":{"name":"InvalidAccessError","code":15,"isDomException":true,"message":"Failed to set the 'timeout' property on 'XMLHttpRequest': Timeouts cannot be set for synchronous requests made from a document."},"conversionCalls":1,"afterOpenTimeout":0,"beforeOpenError":{"name":"InvalidAccessError","code":15,"isDomException":true,"message":"Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests must not set a timeout."},"beforeOpenReadyState":0,"beforeOpenTimeout":25,"asynchronousTimeout":30}"#
    );
}

#[test]
fn xml_http_request_rejects_response_types_for_synchronous_document_requests() {
    let mut vm = new_storage_test_vm("https://xhr-sync-response-type.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const shape = callback => {
    try {
      callback();
      return {name: "missing"};
    } catch (error) {
      return {
        name: error.name,
        code: error.code,
        isDomException: error instanceof DOMException,
        message: error.message
      };
    }
  };

  const beforeOpen = ["arraybuffer", "blob", "json", "text", "document"].map(type => {
    const xhr = new XMLHttpRequest();
    const events = [];
    xhr.onreadystatechange = () => events.push(xhr.readyState);
    xhr.responseType = type;
    const error = shape(() => xhr.open("GET", "/before-open", false));
    return {type, error, events, readyState: xhr.readyState, responseType: xhr.responseType};
  });

  const afterOpen = ["arraybuffer", "blob", "json", "text", "document"].map(type => {
    const xhr = new XMLHttpRequest();
    const events = [];
    xhr.onreadystatechange = () => events.push(xhr.readyState);
    xhr.open("GET", "/after-open", false);
    const error = shape(() => { xhr.responseType = type; });
    return {type, error, events, readyState: xhr.readyState, responseType: xhr.responseType};
  });

  const asynchronous = new XMLHttpRequest();
  asynchronous.open("GET", "/async", true);
  asynchronous.responseType = "json";

  return JSON.stringify({beforeOpen, afterOpen, asynchronous: asynchronous.responseType});
})()
"#,
        )
        .expect("synchronous document XHR responseType probe should run");

    let observed: serde_json::Value =
        serde_json::from_str(&result).expect("responseType probe should return JSON");
    let before = observed["beforeOpen"]
        .as_array()
        .expect("before-open matrix should be an array");
    let after = observed["afterOpen"]
        .as_array()
        .expect("after-open matrix should be an array");
    assert_eq!(before.len(), 5);
    assert_eq!(after.len(), 5);
    for entry in before {
        assert_eq!(entry["error"]["name"], "InvalidAccessError");
        assert_eq!(entry["error"]["code"], 15);
        assert_eq!(entry["error"]["isDomException"], true);
        assert_eq!(
            entry["error"]["message"],
            "Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a response type."
        );
        assert_eq!(entry["events"], serde_json::json!([]));
        assert_eq!(entry["readyState"], 0);
        assert_eq!(entry["responseType"], entry["type"]);
    }
    for entry in after {
        assert_eq!(entry["error"]["name"], "InvalidAccessError");
        assert_eq!(entry["error"]["code"], 15);
        assert_eq!(entry["error"]["isDomException"], true);
        assert_eq!(
            entry["error"]["message"],
            "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be changed for synchronous requests made from a document."
        );
        assert_eq!(entry["events"], serde_json::json!([1]));
        assert_eq!(entry["readyState"], 1);
        assert_eq!(entry["responseType"], "");
    }
    assert_eq!(observed["asynchronous"], "json");
}

#[test]
fn xml_http_request_reopen_in_opened_state_does_not_repeat_readystatechange() {
    let mut vm = new_storage_test_vm("https://xhr-reopen.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  const states = [];
  xhr.onreadystatechange = () => states.push(xhr.readyState);
  xhr.open("GET", "/first");
  xhr.open("GET", "/second", false);
  return JSON.stringify({states, readyState: xhr.readyState, status: xhr.status});
})()
"#,
        )
        .expect("XHR consecutive-open probe should run");

    assert_eq!(result, r#"{"states":[1],"readyState":1,"status":0}"#);
}

#[test]
fn xml_http_request_declared_state_slots_ignore_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://xhr-private-state.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  const upload = xhr.upload;
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name =>
      name.startsWith('__lmXhr') ||
      name === '__lmMethod' ||
      name === '__lmUrl' ||
      name === '__lmResponseHeaders' ||
      name.startsWith('__moliXhr') ||
      name === '__moliChildBrowsingContextHandle')
    .sort();
  const ownNamesBefore = {
    xhr: internalNames(xhr),
    upload: internalNames(upload),
    xhrPrototype: internalNames(XMLHttpRequest.prototype),
    eventTargetPrototype: internalNames(XMLHttpRequestEventTarget.prototype)
  };

  XMLHttpRequest.prototype.__lmXhrReadyState = 99;
  XMLHttpRequest.prototype.__lmXhrStatus = 418;
  XMLHttpRequest.prototype.__lmXhrResponseType = 'arraybuffer';
  XMLHttpRequest.prototype.__lmXhrTimeout = 999;
  XMLHttpRequest.prototype.__lmXhrWithCredentials = false;
  XMLHttpRequestEventTarget.prototype.__moliXhrUsesSimpleEventTarget = false;

  xhr.__lmXhrReadyState = 99;
  xhr.__lmXhrStatus = 418;
  xhr.__lmXhrResponseType = 'arraybuffer';
  xhr.__lmXhrTimeout = 999;
  xhr.__lmXhrWithCredentials = false;
  xhr.__moliChildBrowsingContextHandle = 999999;
  upload.__lmXhrUpload = 'spoof';
  upload.__lmXhrUploadInProgress = true;

  xhr.responseType = 'json';
  xhr.timeout = 250;
  xhr.withCredentials = true;
  xhr.onload = () => 'load';
  upload.onload = () => 'upload-load';
  let listenerHits = 0;
  xhr.addEventListener('readystatechange', () => {
    listenerHits += xhr.readyState === 1 ? 1 : 10;
  });

  const fake = Object.create(XMLHttpRequest.prototype);
  fake.__lmXhrReadyState = 77;
  fake.__lmXhrStatus = 599;
  fake.__lmXhrResponseType = 'blob';
  fake.__lmXhrTimeout = 888;
  fake.__lmXhrWithCredentials = true;

  const fakeValues = [];
  for (const name of ['readyState', 'status', 'responseType', 'timeout', 'withCredentials', 'upload']) {
    try { fakeValues.push(String(fake[name])); }
    catch (error) {
      if (!(error instanceof TypeError)) throw error;
      fakeValues.push(error.name);
    }
  }

  xhr.open('GET', '/state');
  return JSON.stringify({
    ownNamesBefore,
    realValues: [
      xhr.readyState,
      xhr.status,
      xhr.responseType,
      xhr.timeout,
      xhr.withCredentials,
      typeof xhr.onload,
      typeof upload.onload,
      listenerHits
    ].join('|'),
    fakeValues: fakeValues.join('|')
  });
})()
"#,
        )
        .expect("XHR private state spoofing probe should run");

    assert_eq!(
        result,
        r#"{"ownNamesBefore":{"xhr":[],"upload":[],"xhrPrototype":[],"eventTargetPrototype":[]},"realValues":"1|0|json|250|true|function|function|1","fakeValues":"TypeError|TypeError|TypeError|TypeError|TypeError|TypeError"}"#
    );
}

#[test]
fn xml_http_request_send_flag_gates_with_credentials_and_resend() {
    let mut vm = new_storage_test_vm("https://xhr-send-flag-state.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const names = [];
  const expectInvalidState = (callback) => {
    try {
      callback();
      names.push('missing');
    } catch (error) {
      names.push(`${error && error.name}:${error instanceof DOMException}`);
    }
  };

  const unopened = new XMLHttpRequest();
  expectInvalidState(() => unopened.send());

  const xhr = new XMLHttpRequest();
  xhr.withCredentials = true;
  xhr.open('GET', '/never-loaded');
  xhr.withCredentials = false;
  xhr.send();
  expectInvalidState(() => { xhr.withCredentials = true; });
  expectInvalidState(() => xhr.send());
  xhr.abort();
  xhr.withCredentials = true;
  names.push(String(xhr.withCredentials));
  return names.join('|');
})()
"#,
        )
        .expect("xhr send flag state probe should run");

    assert_eq!(
        result,
        "InvalidStateError:true|InvalidStateError:true|InvalidStateError:true|true"
    );
}
#[test]
fn xml_http_request_open_and_abort_keep_accessor_backed_state_without_own_props() {
    let mut vm = new_storage_test_vm("https://xhr-open-abort-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  let aborted = false;
  let errored = false;
  let ended = false;
  let rsListener = false;
  let abortListener = false;
  let errorListener = false;
  let loadendListener = false;
  const xhr = new XMLHttpRequest();
  const progressShape = (event, type) =>
    event instanceof ProgressEvent &&
    event.type === type &&
    event.lengthComputable === false &&
    event.loaded === 0 &&
    event.total === 0 &&
    event.target === xhr &&
    event.currentTarget === xhr;
  xhr.onabort = event => { aborted = progressShape(event, 'abort'); };
  xhr.onerror = () => { errored = true; };
  xhr.onloadend = event => { ended = progressShape(event, 'loadend'); };
  xhr.addEventListener('readystatechange', () => { rsListener = xhr.readyState === 1; });
  xhr.addEventListener('abort', () => { abortListener = true; });
  xhr.addEventListener('error', () => { errorListener = true; });
  xhr.addEventListener('loadend', () => { loadendListener = true; });
  const invalidState = callback => {
    try {
      callback();
      return false;
    } catch (error) {
      return error && error.name === 'InvalidStateError' && error instanceof DOMException;
    }
  };
  xhr.responseType = 'json';
  xhr.timeout = 250;
  xhr.withCredentials = true;
  xhr.open('POST', '/submit');
  const afterOpen = [
    xhr.readyState === 1,
    xhr.status === 0,
    xhr.statusText === '',
    invalidState(() => xhr.responseText),
    xhr.responseURL === '',
    xhr.responseType === 'json',
    xhr.timeout === 250,
    xhr.withCredentials === true,
    Object.keys(xhr).length === 0,
    Object.getOwnPropertyNames(xhr).length === 0
  ];
  xhr.abort();
  return [
    ...afterOpen,
    xhr.readyState === 1,
    xhr.status === 0,
    xhr.statusText === '',
    xhr.responseURL === '',
    invalidState(() => xhr.responseXML),
    aborted,
    errored,
    ended,
    rsListener,
    abortListener,
    errorListener,
    loadendListener,
    Object.keys(xhr).length === 0,
    Object.getOwnPropertyNames(xhr).length === 0
  ].join('|');
})()
"#,
        )
        .expect("xhr open/abort surface probe should run");

    assert_eq!(
        result,
        "true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|false|false|false|true|false|false|false|true|true"
    );
}

#[test]
fn xml_http_request_abort_uses_internal_state_and_resets_completed_response() {
    let mut vm = new_storage_test_vm("https://xhr-abort-internal-state.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  const state = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, "readyState").get;
  const states = [];
  let aborts = 0;
  xhr.onreadystatechange = () => states.push(state.call(xhr));
  xhr.onabort = () => ++aborts;
  Object.defineProperty(xhr, "readyState", { get() { throw new Error("public readyState read"); } });
  xhr.abort();
  const unsent = state.call(xhr);
  xhr.open("POST", "data:text/plain,complete", false);
  xhr.abort();
  const opened = state.call(xhr);
  xhr.send({ toString() { xhr.abort(); return "payload"; } });
  const completed = [state.call(xhr), xhr.status, xhr.responseText];
  xhr.abort();
  return JSON.stringify({ unsent, opened, completed,
    reset: [state.call(xhr), xhr.status, xhr.statusText, xhr.responseText,
      xhr.responseURL, xhr.getAllResponseHeaders()], states, aborts });
})()
"#,
        )
        .expect("abort should use private state and clear a completed response without events");
    assert_eq!(
        result,
        r#"{"unsent":0,"opened":1,"completed":[4,200,"complete"],"reset":[0,0,"","","",""],"states":[1,4],"aborts":0}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_abort_preserves_request_started_by_readystatechange() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-abort-reopen.test/");
    vm.eval(
        r#"
(() => {
  const xhr = new XMLHttpRequest();
  const events = globalThis.__xhrAbortReopenEvents = [];
  let restarted = false;
  xhr.onreadystatechange = () => {
    if (xhr.readyState === 4 && !restarted) {
      restarted = true;
      events.push(`abort-ready:${xhr.readyState}:${xhr.status}`);
      xhr.open("GET", "data:text/plain,second");
      xhr.send();
      events.push(`reopened:${xhr.readyState}`);
    }
  };
  xhr.onloadstart = () => {
    if (!restarted) {
      xhr.abort();
      events.push(`after-abort:${xhr.readyState}`);
    }
  };
  xhr.onabort = () => events.push(`abort:${xhr.readyState}`);
  xhr.onload = () => events.push(`load:${xhr.responseText}`);
  xhr.onloadend = () => events.push(`loadend:${xhr.readyState}`);
  xhr.open("GET", "data:text/plain,first");
  xhr.send();
})()
"#,
    )
    .expect("abort readystatechange should be able to reopen and send another request");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    assert_eq!(
        vm.eval("__xhrAbortReopenEvents.join('|')")
            .expect("replacement request events"),
        "abort-ready:4:0|reopened:1|abort:1|loadend:1|after-abort:1|load:second|loadend:4"
    );
}

#[test]
fn xml_http_request_methods_apply_webidl_argument_conversion() {
    let mut vm = new_storage_test_vm("https://xhr-webidl-args.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const xhr = new XMLHttpRequest();
  xhr.open('GET', '/headers');
  const mimeXhr = new XMLHttpRequest();
  return [
    probe(() => (new XMLHttpRequest()).open('GET', '/sync', false)),
    probe(() => (new XMLHttpRequest()).open('GET')),
    probe(() => (new XMLHttpRequest()).open('G\u0100T', '/')),
    probe(() => (new XMLHttpRequest()).open('GET', '/', true, Symbol())),
    probe(() => xhr.setRequestHeader('X-Test', 'one')),
    probe(() => xhr.setRequestHeader('X-\u0100', 'value')),
    probe(() => xhr.setRequestHeader('X-Test', Symbol())),
    probe(() => xhr.getResponseHeader(Symbol())),
    probe(() => mimeXhr.overrideMimeType()),
    probe(() => mimeXhr.overrideMimeType(Symbol())),
    probe(() => mimeXhr.overrideMimeType({
      toString() {
        throw new RangeError('mime');
      }
    })),
    probe(() => mimeXhr.overrideMimeType(undefined))
  ].join('|');
})()
"#,
        )
        .expect("xhr WebIDL argument conversion probe should run");

    assert_eq!(
        result,
        "undefined|throw:TypeError|throw:TypeError|throw:TypeError|undefined|throw:TypeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:RangeError|undefined"
    );
}
#[test]
fn xml_http_request_set_request_header_preserves_validation_order() {
    let mut vm = new_storage_test_vm("https://xhr-header-validation.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return callback() === undefined ? "undefined" : "unexpected return value";
    } catch (error) {
      return error instanceof DOMException
        ? "DOM:" + error.name + ":" + error.code : error.name;
    }
  };
  const unopened = new XMLHttpRequest();
  const xhr = new XMLHttpRequest();
  xhr.open("GET", "/headers");
  const conversions = [];
  const entered = new XMLHttpRequest();
  return JSON.stringify({
    unopenedBadSyntax: probe(() => unopened.setRequestHeader("bad:name", "bad\nvalue")),
    unopenedNonByteString: probe(() => unopened.setRequestHeader("X-Test", "\u0100")),
    forbiddenUnopened: probe(() => unopened.setRequestHeader("Host", "example.test")),
    invalidNames: ["", "x y", "x:y", "\u00ff", "\u007f"].map(
      name => probe(() => xhr.setRequestHeader(name, "ok"))),
    invalidValues: ["x\0x", "x\rx", "x\nx"].map(
      value => probe(() => xhr.setRequestHeader("X-Test", value))),
    forbiddenBadValue: probe(() => xhr.setRequestHeader("Host", "x\nx")),
    forbiddenValidValue: probe(() => xhr.setRequestHeader("Host", "example.test")),
    emptyValue: probe(() => xhr.setRequestHeader("X-Test", "")),
    normalizedLineEnds: probe(() => xhr.setRequestHeader("X-Test", "\r\n \tvalue\r\n ")),
    otherBytes: probe(() => xhr.setRequestHeader("X-Test", "\u000b\u000c\u0085\u00a0")),
    reentrantConversion: probe(() => entered.setRequestHeader({
      toString() { conversions.push("name"); return "X-Test"; }
    }, {
      toString() {
        conversions.push("value");
        entered.open("GET", "/headers");
        return " value ";
      }
    })),
    conversions
  });
})()
"#,
        )
        .expect("XHR request header validation probe should run");
    let observed: serde_json::Value =
        serde_json::from_str(&result).expect("parse XHR header validation result");
    assert_eq!(
        observed,
        serde_json::json!({
            "unopenedBadSyntax": "DOM:InvalidStateError:11",
            "unopenedNonByteString": "TypeError",
            "forbiddenUnopened": "DOM:InvalidStateError:11",
            "invalidNames": vec!["DOM:SyntaxError:12"; 5],
            "invalidValues": vec!["DOM:SyntaxError:12"; 3],
            "forbiddenBadValue": "DOM:SyntaxError:12",
            "forbiddenValidValue": "undefined",
            "emptyValue": "undefined",
            "normalizedLineEnds": "undefined",
            "otherBytes": "undefined",
            "reentrantConversion": "undefined",
            "conversions": ["name", "value"],
        })
    );
}

#[test]
fn xml_http_request_blob_response_uses_final_mime_type() {
    let cases: &[(&[&str], Option<&str>, &str)] = &[
        (&[], None, "text/xml"),
        (&[""], None, "text/xml"),
        (&["invalid", "*/*"], None, "text/xml"),
        (&["TEXT/PLAIN;CHARSET=GBK"], None, "text/plain;charset=GBK"),
        (&["text/plain;title=ÿ"], None, "text/plain;title=\"ÿ\""),
        (
            &["text/html;charset=GBK", "text/html;x=y"],
            None,
            "text/html;x=y;charset=GBK",
        ),
        (
            &[
                "text/html;charset=GBK",
                "text/html;charset=UTF-8",
                "text/html",
            ],
            None,
            "text/html;charset=GBK",
        ),
        (
            &["text/html;charset=GBK", "x/x", "text/html"],
            None,
            "text/html",
        ),
        (
            &["text/html;title=\"A,B\"", "invalid"],
            None,
            "text/html;title=\"A,B\"",
        ),
        (&["text/plain"], Some("text/custom"), "text/custom"),
        (
            &["text/plain"],
            Some("TEXT/HTML;CHARSET=GBK"),
            "text/html;charset=GBK",
        ),
        (&["text/plain"], Some("x/x;title=ÿ"), "x/x;title=\"ÿ\""),
        (&[], Some("invalid"), "application/octet-stream"),
        (&[], Some(""), "application/octet-stream"),
        (&[], Some("*/*"), "*/*"),
    ];
    for (headers, override_mime, expected) in cases {
        let mut vm = new_storage_test_vm("https://xhr-override-mime.test/");

        vm.eval(
            r#"
(() => {
  globalThis.__xhrMime = new XMLHttpRequest();
  __xhrMime.open('GET', '/mime');
  __xhrMime.responseType = 'blob';
  return 'ready';
})()
"#,
        )
        .expect("xhr override MIME setup should run");
        if let Some(override_mime) = override_mime {
            vm.eval(&format!(
                "__xhrMime.overrideMimeType({});",
                serde_json::to_string(override_mime).unwrap()
            ))
            .unwrap();
        }
        let headers = headers
            .iter()
            .map(|value| ("Content-Type".to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>();
        let headers = moli_fetch::headers_from_byte_strings(&headers).unwrap();

        let context_ptr: *const v8::Global<v8::Context> =
            &vm.current_main_world().unwrap().context as *const _;
        vm.renderer_document_isolate
            .with_entered_renderer_document_isolate(move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);
                let global = context.global(scope);
                let key = v8::String::new(scope, "__xhrMime").expect("xhr key should allocate");
                let xhr_value = global
                    .get(scope, key.into())
                    .expect("stored XHR should be readable");
                let xhr = v8::Local::<v8::Object>::try_from(xhr_value)
                    .expect("stored XHR should be an object");
                crate::network_host::apply_xhr_response_body_source(
                    scope,
                    xhr,
                    moli_fetch::ResponseHead {
                        request_include_credentials: false,

                        status_text: None,
                        final_url: Url::parse("https://xhr-override-mime.test/mime")
                            .expect("response URL should parse"),
                        status: 200,
                        headers,
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        redirected: false,
                        redirect_chain: Vec::new(),
                        from_cache: false,
                        cache_state: Default::default(),
                        preload_state: Default::default(),
                        network_metadata: Default::default(),
                    },
                    moli_fetch::ResponseBody::materialized_bytes(b"body".to_vec()),
                );
                Ok(())
            })
            .expect("xhr response should apply");

        let result = vm
            .eval(
                r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  return [
    __xhrMime.readyState,
    __xhrMime.response.type,
    probe(() => __xhrMime.overrideMimeType('text/plain'))
  ].join('|');
})()
"#,
            )
            .expect("xhr override MIME response probe should run");

        assert_eq!(result, format!("4|{expected}|throw:InvalidStateError"));

        let roundtrip = vm
            .eval(
                r#"
(() => {
  const url = URL.createObjectURL(__xhrMime.response);
  try {
    const xhr = new XMLHttpRequest();
    xhr.open('GET', url, false);
    xhr.send();
    return xhr.getResponseHeader('Content-Type');
  } finally {
    URL.revokeObjectURL(url);
  }
})()
"#,
            )
            .expect("Blob URL response should preserve MIME header bytes");
        assert_eq!(roundtrip, *expected);
    }
}

#[test]
fn xml_http_request_default_response_type_parses_response_xml_for_document_mime() {
    let mut vm = new_storage_test_vm("https://xhr-response-xml.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__xhrXml = new XMLHttpRequest();
  __xhrXml.open('GET', '/xml-doc');
  __xhrXml.overrideMimeType('text/xml');

  globalThis.__xhrPlain = new XMLHttpRequest();
  __xhrPlain.open('GET', '/plain');
  return 'ready';
})()
"#,
    )
    .expect("xhr responseXML setup should run");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            let global = context.global(scope);

            let xml_key = v8::String::new(scope, "__xhrXml").expect("xhr xml key should allocate");
            let xml_xhr = global
                .get(scope, xml_key.into())
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .expect("stored XML XHR should be an object");
            crate::network_host::apply_xhr_response_body_source(
                scope,
                xml_xhr,
                moli_fetch::ResponseHead {
                    request_include_credentials: false,

                    status_text: None,
                    final_url: Url::parse("https://xhr-response-xml.test/xml-doc")
                        .expect("XML response URL should parse"),
                    status: 200,
                    headers: vec![("Content-Type".to_owned(), b"text/plain".to_vec())],
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                moli_fetch::ResponseBody::materialized_bytes(
                    b"<!DOCTYPE html><html><body></body></html>".to_vec(),
                ),
            );

            let plain_key =
                v8::String::new(scope, "__xhrPlain").expect("xhr plain key should allocate");
            let plain_xhr = global
                .get(scope, plain_key.into())
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                .expect("stored plain XHR should be an object");
            crate::network_host::apply_xhr_response_body_source(
                scope,
                plain_xhr,
                moli_fetch::ResponseHead {
                    request_include_credentials: false,

                    status_text: None,
                    final_url: Url::parse("https://xhr-response-xml.test/plain")
                        .expect("plain response URL should parse"),
                    status: 200,
                    headers: vec![("Content-Type".to_owned(), b"text/plain".to_vec())],
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                moli_fetch::ResponseBody::materialized_bytes(b"plain text".to_vec()),
            );
            Ok(())
        })
        .expect("xhr responses should apply");

    let result = vm
        .eval(
            r#"
(() => {
  const created = __xhrXml.responseXML.createElement('wpt-xhr-response-doc');
  return [
    __xhrXml.readyState,
    __xhrXml.response === __xhrXml.responseText,
    __xhrXml.responseXML && __xhrXml.responseXML.documentElement.localName,
    created.ownerDocument === __xhrXml.responseXML,
    __xhrXml.responseXML.createElement('wpt-xhr-response-doc') instanceof HTMLElement,
    __xhrPlain.responseXML === null
  ].join('|');
})()
"#,
        )
        .expect("xhr responseXML probe should run");

    assert_eq!(result, "4|true|html|true|false|true");
}

#[test]
fn xml_http_request_response_document_uses_response_url_and_requester_origin() {
    let environment = moli_v8_platform::ProcessEnvironmentOwner::default();
    for child_realm in [false, true] {
        for (mime, response_type) in [
            ("application/xml", ""),
            ("application/xml", "document"),
            ("text/html", "document"),
        ] {
            let mut vm = new_parsed_test_vm(
                "https://requester.example/page/index.html",
                "<!doctype html><html><body></body></html>",
            );
            environment.set_timezone(Some("UTC")).unwrap();
            vm.eval(&format!(
                r#"(() => {{
                    const frame = document.createElement('iframe');
                    document.body.appendChild(frame);
                    globalThis.__originRealm = {child_realm} ? frame.contentWindow : self;
                    globalThis.__documentXhr = new __originRealm.XMLHttpRequest();
                    __documentXhr.open('GET', '/initial');
                    __documentXhr.responseType = '{response_type}';
                }})()"#
            ))
            .expect("create XHR in its owning realm");
            let context_ptr: *const v8::Global<v8::Context> =
                &vm.current_main_world().unwrap().context;
            vm.renderer_document_isolate.with_entered_renderer_document_isolate(move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);
                let xhr = context.global(scope).get(scope, v8str(scope, "__documentXhr").into())
                    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok()).unwrap();
                crate::network_host::apply_xhr_response_body_source(
                    scope,
                    xhr,
                    moli_fetch::ResponseHead {
request_include_credentials: false,

                        status_text: None,
                        final_url: Url::parse("https://response.example/resource/doc#fragment").unwrap(),
                        status: 200,
                        headers: vec![
                            ("Content-Type".to_owned(), mime.as_bytes().to_vec()),
                            ("lAsT-mOdIfIeD".to_owned(), b"Thu, 01 Jan 1970 01:23:45 GMT".to_vec()),
                        ],
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        redirected: false,
                        redirect_chain: Vec::new(),
                        from_cache: false,
                        cache_state: Default::default(),
                        preload_state: Default::default(),
                        negotiated_http_version: None,
                    },
                    moli_fetch::ResponseBody::materialized_bytes(br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><base href="../assets/" /></head><body><a id="link" href="child">link</a></body></html>"#.to_vec()),
                );
                Ok(())
            }).expect("deliver response from a different origin in the parent realm");
            let result = vm
                .eval(
                    r#"(() => {
                const doc = __documentXhr.responseXML;
                const check = (value, message) => { if (!value) throw new Error(message); };
                const url = 'https://response.example/resource/doc#fragment';
                check(doc instanceof __originRealm.Document, 'XHR creation realm');
                check(doc.URL === url && doc.documentURI === url, 'response URL metadata');
                check(__documentXhr.responseURL === url.split('#')[0], 'responseURL serialization');
                check(doc.domain === 'requester.example', 'origin belongs to requester');
                check(doc.defaultView === null && doc.hidden, 'windowless response document');
                check(doc.lastModified === '01/01/1970 01:23:45', 'response source modification time');
                const getter = Object.getOwnPropertyDescriptor(Document.prototype, 'lastModified').get;
                check(getter.call(doc) === doc.lastModified, 'cross-realm metadata getter');
                check(doc.baseURI === 'https://response.example/assets/', 'relative parsed base');
                const link = doc.getElementById('link');
                check(link.href === 'https://response.example/assets/child', 'relative link');
                doc.querySelector('base').remove();
                check(doc.baseURI === url && link.baseURI === url, 'base removal');
                const base = doc.createElementNS('http://www.w3.org/1999/xhtml', 'base');
                base.href = '../changed/';
                doc.documentElement.appendChild(base);
                check(doc.baseURI === 'https://response.example/changed/', 'base insertion');
                document.head.appendChild(base);
                check(doc.baseURI === url, 'base adoption');
                __documentXhr.open('GET', '/next');
                check(__documentXhr.responseXML === null && doc.URL === url, 'XHR reuse');
                check(doc.lastModified === '01/01/1970 01:23:45', 'source time survives XHR reuse');
                return 'ok';
            })()"#,
                )
                .expect("response document metadata should remain coherent");
            assert_eq!(
                result, "ok",
                "child_realm={child_realm}, mime={mime}, response_type={response_type}"
            );
        }
    }
}

#[test]
fn xhr_streamed_response_documents_keep_distinct_source_modification_times() {
    let environment = moli_v8_platform::ProcessEnvironmentOwner::default();
    for (mime, response_type) in [
        ("application/xml", ""),
        ("application/xml", "document"),
        ("text/html", "document"),
    ] {
        let mut vm = new_storage_test_vm("https://xhr-document-modified.test/");
        vm.document_runtime
            .set_document_source_last_modified(Some(5_025_000.0));
        environment.set_timezone(Some("UTC")).unwrap();
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval(
            r#"
            globalThis.__modifiedXhr = new XMLHttpRequest();
            globalThis.__responseDocuments = [];
            __modifiedXhr.onload = () => __responseDocuments.push(__modifiedXhr.responseXML);
        "#,
        )
        .unwrap();
        for (header, expected) in [
            (
                Some("Sun, 06 Nov 1994 08:49:37 GMT"),
                Some("11/06/1994 08:49:37"),
            ),
            (
                Some("Thu, 01 Jan 1970 00:00:00 GMT"),
                Some("01/01/1970 00:00:00"),
            ),
            (Some("not a date"), None),
            (None, None),
        ] {
            vm.eval(&format!(
                r#"
                __modifiedXhr.open('GET', '/response');
                __modifiedXhr.responseType = '{response_type}';
                __modifiedXhr.send();
            "#
            ))
            .unwrap();
            let pending = vm.take_pending_subresource_fetch_infos();
            assert_eq!(pending.len(), 1);
            let request = &pending[0];
            let mut headers = vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())];
            if let Some(header) = header {
                headers.push(("lAsT-mOdIfIeD".to_owned(), header.as_bytes().to_vec()));
            }
            let body_source_id = crate::network_host::new_network_body_source_id();
            vm.start_streaming_async_subresource_fetch(
                crate::types::AsyncSubresourceStreamingStarted {
                    internal_id: request.internal_id,
                    request_url: request.url.clone(),
                    request_method: "GET".to_owned(),
                    request_headers: Default::default(),
                    request_body: None,
                    skip_fetch_security_validation: false,
                    response_filter: None,
                    body_source_id,
                    head: moli_fetch::ResponseHead {
                        request_include_credentials: false,

                        final_url: request.url.clone(),
                        status: 200,
                        status_text: None,
                        headers,
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        redirected: false,
                        redirect_chain: Vec::new(),
                        from_cache: false,
                        cache_state: Default::default(),
                        preload_state: Default::default(),
                        negotiated_http_version: None,
                    },
                    network_request_headers: None,
                },
            )
            .unwrap();
            for chunk in [
                b"<html><body>".as_slice(),
                b"response</body></html>".as_slice(),
            ] {
                vm.append_streaming_async_subresource_fetch_chunk(body_source_id, chunk.to_vec());
                assert_eq!(
                    vm.eval("__modifiedXhr.responseXML === null").unwrap(),
                    "true"
                );
            }
            vm.finish_streaming_async_subresource_fetch(
                request.internal_id,
                body_source_id,
                Ok(()),
            )
            .unwrap();
            if let Some(expected) = expected {
                assert_eq!(
                    vm.eval("__modifiedXhr.responseXML.lastModified").unwrap(),
                    expected
                );
            } else {
                assert_eq!(vm.eval(r#"(() => {
                    const doc = __modifiedXhr.responseXML;
                    const match = /^(\d\d)\/(\d\d)\/(\d{4}) (\d\d):(\d\d):(\d\d)$/.exec(doc.lastModified);
                    const time = Date.UTC(+match[3], +match[1] - 1, +match[2], +match[4], +match[5], +match[6]);
                    return Math.abs(Date.now() - time) < 5000;
                })()"#).unwrap(), "true", "mime={mime}, response_type={response_type}, header={header:?}");
            }
        }
        assert_eq!(
            vm.eval(
                r#"(() => {
            const [first, second, third, fourth] = __responseDocuments;
            __modifiedXhr.abort();
            first.documentElement.remove();
            return JSON.stringify([
                first.lastModified, second.lastModified,
                document.lastModified, first !== second && third !== fourth
            ]);
        })()"#
            )
            .unwrap(),
            r#"["11/06/1994 08:49:37","01/01/1970 00:00:00","01/01/1970 01:23:45",true]"#
        );
        environment.set_timezone(Some("Asia/Shanghai")).unwrap();
        assert_eq!(
            vm.eval("__responseDocuments[0].lastModified").unwrap(),
            "11/06/1994 16:49:37"
        );
    }
}

#[test]
fn xhr_response_decoding_uses_headers_received_overrides_for_buffered_and_streamed_bytes() {
    for streaming in [false, true] {
        for (chunks, partial, expected) in [
            (
                vec![vec![0x83], vec![0x65, 0x83], vec![0x58, 0x83, 0x67]],
                vec!["", "テ", "テスト"],
                "テスト",
            ),
            (
                vec![vec![0xff], vec![0xfe, b'A'], vec![0, 0xe9], vec![0]],
                vec!["", "", "A", "Aé"],
                "Aé",
            ),
        ] {
            let mut vm = new_storage_test_vm("https://xhr-response-decoding.test/");
            vm.set_fetch_subresource_interception(
                crate::types::SubresourceInterceptionClasses::for_resource_type(
                    crate::types::SubresourceResourceType::Xhr,
                ),
            );
            vm.eval(
                r#"
                globalThis.__decodingXhr = new XMLHttpRequest();
                globalThis.__decodingHeadersText = null;
                __decodingXhr.open('GET', '/response');
                __decodingXhr.onreadystatechange = () => {
                    if (__decodingXhr.readyState === 2) {
                        __decodingHeadersText = __decodingXhr.responseText;
                        __decodingXhr.overrideMimeType('text/plain;charset=Shift_JIS');
                    }
                };
                __decodingXhr.send();
            "#,
            )
            .unwrap();
            let requests = vm.take_pending_subresource_fetch_infos();
            assert_eq!(requests.len(), 1);
            let request = &requests[0];
            let bytes = chunks.concat();
            let head = moli_fetch::ResponseHead {
                request_include_credentials: false,

                final_url: request.url.clone(),
                status: 200,
                status_text: None,
                headers: vec![
                    (
                        "Content-Type".to_owned(),
                        b"text/plain;charset=UTF-8".to_vec(),
                    ),
                    (
                        "Content-Length".to_owned(),
                        bytes.len().to_string().into_bytes(),
                    ),
                ],
                request_cookie_report: None,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                negotiated_http_version: None,
            };
            if streaming {
                let body_source_id = crate::network_host::new_network_body_source_id();
                vm.start_streaming_async_subresource_fetch(
                    crate::types::AsyncSubresourceStreamingStarted {
                        internal_id: request.internal_id,
                        request_url: request.url.clone(),
                        request_method: "GET".to_owned(),
                        request_headers: Default::default(),
                        request_body: None,
                        skip_fetch_security_validation: false,
                        response_filter: None,
                        body_source_id,
                        head,
                        network_request_headers: None,
                    },
                )
                .unwrap();
                for (chunk, text) in chunks.into_iter().zip(partial) {
                    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, chunk);
                    assert_eq!(vm.eval("__decodingXhr.responseText").unwrap(), text);
                }
                vm.finish_streaming_async_subresource_fetch(
                    request.internal_id,
                    body_source_id,
                    Ok(()),
                )
                .unwrap();
            } else {
                let context_ptr: *const v8::Global<v8::Context> =
                    &vm.current_main_world().unwrap().context;
                vm.renderer_document_isolate
                    .with_entered_renderer_document_isolate(move |isolate| {
                        let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                        let scope = &mut scope.init();
                        let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                        let scope = &mut v8::ContextScope::new(scope, context);
                        let xhr = context
                            .global(scope)
                            .get(scope, v8str(scope, "__decodingXhr").into())
                            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                            .unwrap();
                        crate::network_host::apply_xhr_response_body_source(
                            scope,
                            xhr,
                            head,
                            moli_fetch::ResponseBody::materialized_bytes(bytes),
                        );
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(vm.eval("__decodingHeadersText").unwrap(), "");
            assert_eq!(vm.eval("__decodingXhr.responseText").unwrap(), expected);
            assert_eq!(vm.eval("__decodingXhr.response === __decodingXhr.responseText && __decodingXhr.readyState === 4").unwrap(), "true");
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn xhr_queued_response_retains_legacy_bytes_and_decodes_json_as_utf8() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-queued-decoding.test/");
    vm.eval(r#"
        globalThis.__queuedDecoding = [];
        for (const [url, type, override] of [
            ['data:text/plain;charset=windows-1252,%FF', '', null],
            ['data:text/plain;charset=utf-8,%83%65%83%58%83%67', '', 'text/plain;charset=Shift_JIS'],
            ['data:application/json;charset=windows-1252,%EF%BB%BF%7B%22x%22%3A1%7D', 'json', null],
            ['data:text/html,%3Cmeta%20charset=windows-1252%3E%3Cx%3E%FF%3C%2Fx%3E', 'document', null],
        ]) {
            const xhr = new XMLHttpRequest();
            xhr.open('GET', url);
            xhr.responseType = type;
            xhr.onreadystatechange = () => {
                if (xhr.readyState === 2 && override) xhr.overrideMimeType(override);
            };
            xhr.onload = () => __queuedDecoding.push(type === 'json' ? xhr.response.x :
                type === 'document' ? [xhr.response.querySelector('x').textContent, xhr.response.characterSet] : xhr.responseText);
            xhr.send();
        }
    "#).unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    assert_eq!(
        vm.eval("JSON.stringify(__queuedDecoding)").unwrap(),
        r#"["ÿ","テスト",1,["ÿ","windows-1252"]]"#
    );
}

#[test]
fn xml_http_request_serializes_document_bodies_and_limits_charset_rewriting_to_text() {
    let mut vm = new_storage_test_vm("https://xhr-document-body.test/");
    vm.eval(
        r#"
            globalThis.__xhrBodyFixtures = (() => {
                    const xml = document.implementation.createDocument('urn:test', 'root');
                    xml.documentElement.textContent = 'caf\u00e9\ud800';
                    const html = document.implementation.createHTMLDocument();
                    html.body.innerHTML = '<p>caf\u00e9 &amp;<br></p><template><b>x</b></template>';
                    const empty = document.implementation.createDocument(null, null);
                    const bogus = document.implementation.createDocument(null, null);
                    const element = bogus.createElement('test:test');
                    element.setAttribute('x', '\ud800');
                    bogus.appendChild(element);
                    const xhtml = new DOMParser().parseFromString('<html xmlns="http://www.w3.org/1999/xhtml"><br/></html>', 'application/xhtml+xml');
                    for (const doc of [xml, html, empty, bogus, xhtml]) {
                        Object.defineProperties(doc, {
                            toString: {value() { throw new Error('Document toString'); }},
                            contentType: {get() { throw new Error('Document contentType'); }},
                            nodeType: {get() { throw new Error('Document nodeType'); }},
                        });
                    }
                    const ordinaryElement = document.createElement('div');
                    ordinaryElement.toString = () => 'element text';
                    const spoof = {nodeType: 9, toString() { return 'ordinary text'; }};
                    const form = new FormData();
                    const xhr = new XMLHttpRequest();
                    xhr.open('POST', '/');
                    xhr.setRequestHeader('Content-Type', 'Text/Plain; Charset=ASCII;keep="alpha;beta"');
                    return [xhr, [
                        [xml, '<root xmlns="urn:test">caf\u00e9\ufffd</root>', 'application/xml;charset=UTF-8', true],
                        [html, '<!DOCTYPE html><html><head></head><body><p>caf\u00e9 &amp;<br></p><template><b>x</b></template></body></html>', 'text/html;charset=UTF-8', true],
                        [empty, '', 'application/xml;charset=UTF-8', true],
                        [bogus, '<test:test x="\ufffd"/>', 'application/xml;charset=UTF-8', true],
                        [xhtml, '<html xmlns="http://www.w3.org/1999/xhtml"><br /></html>', 'application/xml;charset=UTF-8', true],
                        [ordinaryElement, 'element text', 'text/plain;charset=UTF-8', true],
                        [spoof, 'ordinary text', 'text/plain;charset=UTF-8', true],
                        ['caf\u00e9\ud800', 'caf\u00e9\ufffd', 'text/plain;charset=UTF-8', true],
                        ['', '', 'text/plain;charset=UTF-8', true],
                        [new URLSearchParams({q: 'caf\u00e9'}), 'q=caf%C3%A9', 'application/x-www-form-urlencoded;charset=UTF-8', true],
                        [new Blob(['bytes'], {type: 'text/plain;charset=ascii'}), 'bytes', 'text/plain;charset=ascii', false],
                        [new Uint8Array([65, 66]), 'AB', null, false],
                        [null, null, null, false],
                        [form, undefined, undefined, false],
                    ]];
            })();
            void 0;
        "#,
    )
    .expect("create body fixtures");
    vm.with_default_context_scope_for_test(|scope, _host| {
        let key = v8::String::new(scope, "__xhrBodyFixtures").expect("body fixture key");
        let global = scope.get_current_context().global(scope);
        let fixtures = global.get(scope, key.into()).expect("get body fixtures");
        let fixtures = v8::Local::<v8::Array>::try_from(fixtures).expect("body fixture array");
        let xhr_value = fixtures.get_index(scope, 0).expect("xhr fixture");
        let xhr = v8::Local::<v8::Object>::try_from(xhr_value).expect("xhr object");
        let cases_value = fixtures.get_index(scope, 1).expect("body cases");
        let cases = v8::Local::<v8::Array>::try_from(cases_value).expect("body cases array");
        for index in 0..cases.length() {
            let case = cases.get_index(scope, index).expect("body case");
            let case = v8::Local::<v8::Array>::try_from(case).expect("body case array");
            let body = case.get_index(scope, 0).expect("body value");
            let prepared = crate::network_host::prepare_xhr_send_body(scope, body)
                .expect("prepare body without observing Document properties");
            let expected_bytes = case.get_index(scope, 1).expect("expected bytes");
            let expected_type = case.get_index(scope, 2).expect("expected type");
            let rewrite = case.get_index(scope, 3).expect("charset policy").is_true();
            if expected_bytes.is_null() {
                assert!(prepared.body.is_none());
            } else if !expected_bytes.is_undefined() {
                let expected = expected_bytes
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.body.as_deref(),
                    Some(expected.as_bytes()),
                    "case {index}"
                );
            }
            if expected_type.is_null() {
                assert!(prepared.default_content_type.is_none());
            } else if !expected_type.is_undefined() {
                let expected = expected_type
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.default_content_type.as_deref(),
                    Some(expected.as_str()),
                    "case {index}"
                );
            }
            let headers = crate::network_host::xhr_author_request_headers(scope, xhr, &prepared);
            assert_eq!(
                headers,
                [(
                    "Content-Type".to_owned(),
                    if rewrite {
                        "text/plain;charset=UTF-8;keep=\"alpha;beta\"".to_owned()
                    } else {
                        "Text/Plain; Charset=ASCII;keep=\"alpha;beta\"".to_owned()
                    }
                )],
                "case {index}"
            );
        }
        Ok(())
    })
    .expect("document body preparation probe should run");
}

#[test]
fn xml_http_request_send_body_applies_webidl_conversion() {
    let vm = new_storage_test_vm("https://xhr-send-body-webidl.test/");
    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;

    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);

            let string_body =
                v8::String::new(scope, "payload").expect("body string should allocate");
            let prepared = crate::network_host::prepare_xhr_send_body(scope, string_body.into())
                .expect("string body should convert");
            assert_eq!(prepared.body.as_deref(), Some(b"payload".as_slice()));
            assert_eq!(
                prepared.default_content_type.as_deref(),
                Some("text/plain;charset=UTF-8")
            );

            let symbol = v8::Symbol::new(scope, None);
            let symbol_error =
                match crate::network_host::prepare_xhr_send_body(scope, symbol.into()) {
                    Ok(_) => panic!("Symbol body should be rejected by USVString conversion"),
                    Err(error) => error,
                };
            assert_eq!(
                symbol_error.to_string(),
                "XMLHttpRequest.send: Argument 1 can not be converted to USVString"
            );

            let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
            let mut scope = try_catch.init();
            let source =
                v8::String::new(&scope, "({ toString() { throw new RangeError('body'); } })")
                    .expect("throwing body source should allocate");
            let script = v8::Script::compile(&scope, source, None)
                .expect("throwing body script should compile");
            let throwing_body =
                crate::script_execution::execute_compiled_script(&mut scope, script)
                    .expect("throwing body object should create");
            let throwing_error =
                match crate::network_host::prepare_xhr_send_body(&mut scope, throwing_body) {
                    Ok(_) => panic!("throwing stringifier should propagate as a pending exception"),
                    Err(error) => error,
                };
            assert!(throwing_error.is_pending_exception());
            assert!(scope.has_caught());
            let exception = scope.exception().expect("RangeError should be caught");
            let name_key = v8::String::new(&scope, "name").expect("name key should allocate");
            let name = v8::Local::<v8::Object>::try_from(exception)
                .expect("caught exception should be an object")
                .get(&scope, name_key.into())
                .expect("exception name should be readable")
                .to_string(&scope)
                .expect("exception name should stringify")
                .to_rust_string_lossy(&scope);
            assert_eq!(name, "RangeError");
            Ok(())
        })
        .expect("xhr send body WebIDL conversion probe should run");
}
#[test]
fn xml_http_request_send_callback_parses_webidl_body_argument() {
    let mut vm = new_storage_test_vm("https://xhr-send-callback-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const xhr = new XMLHttpRequest();
  xhr.open('POST', '/submit');
  const symbol = probe(() => xhr.send(Symbol('body')));
  const throwing = probe(() => xhr.send({ toString() { throw new RangeError('body'); } }));

  const get = new XMLHttpRequest();
  get.open('GET', '/ignored-body');
  const getSymbolBody = probe(() => get.send(Symbol('ignored')));

  const lowercaseGet = new XMLHttpRequest();
  lowercaseGet.open('get', '/ignored-lower-body');
  const lowercaseGetSymbolBody = probe(() => lowercaseGet.send(Symbol('ignored')));

  return [symbol, throwing, getSymbolBody, lowercaseGetSymbolBody].join('|');
})()
            "#,
        )
        .expect("xhr send callback WebIDL body probe should run");

    assert_eq!(
        result,
        "throw:TypeError|throw:RangeError|throw:TypeError|throw:TypeError"
    );
}
#[test]
fn xml_http_request_accessors_apply_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://xhr-accessor-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const messageProbe = callback => {
    try {
      callback();
      return 'no-throw';
    } catch (error) {
      return String(error && error.message).includes('__lmXhrTimeout') ? 'leaked' : 'public';
    }
  };
  const xhr = new XMLHttpRequest();
  let responseTypeToStringCalls = 0;
  let withCredentialsValueOfCalls = 0;
  return [
    probe(() => { xhr.timeout = -1; return xhr.timeout; }),
    probe(() => { xhr.timeout = Symbol(); }),
    messageProbe(() => { xhr.timeout = Symbol(); }),
    probe(() => { xhr.timeout = { valueOf() { throw new RangeError('timeout'); } }; }),
    probe(() => {
      xhr.responseType = {
        toString() {
          responseTypeToStringCalls += 1;
          return 'json';
        }
      };
      return `${xhr.responseType}:${responseTypeToStringCalls}`;
    }),
    probe(() => { xhr.responseType = Symbol(); }),
    probe(() => { xhr.responseType = 'moz-blob'; return xhr.responseType; }),
    probe(() => {
      xhr.withCredentials = {
        valueOf() {
          withCredentialsValueOfCalls += 1;
          return false;
        }
      };
      return `${xhr.withCredentials}:${withCredentialsValueOfCalls}`;
    }),
    probe(() => { xhr.withCredentials = Symbol(); return xhr.withCredentials; })
  ].join('|');
})()
"#,
        )
        .expect("xhr accessor WebIDL conversion probe should run");

    assert_eq!(
        result,
        "4294967295|throw:TypeError|public|throw:RangeError|json:1|throw:TypeError|json|true:0|true"
    );
}
#[test]
fn progress_event_constructor_applies_webidl_init_conversion() {
    let mut vm = new_storage_test_vm("https://progress-event-webidl-args.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const event = new ProgressEvent('progress', {
    bubbles: 1,
    cancelable: '',
    lengthComputable: 1,
    loaded: 1.9,
    total: NaN
  });
  const empty = new ProgressEvent('empty', null);
  const ownSlots = Object.getOwnPropertyNames(event)
    .filter(name => name.startsWith('__lmProgressEvent'))
    .sort()
    .join(',');
  const loadedGetter = Object.getOwnPropertyDescriptor(ProgressEvent.prototype, 'loaded').get;
  const fake = { __lmProgressEventLoaded: 99 };
  return [
    event.type,
    event.bubbles,
    event.cancelable,
    event.lengthComputable,
    event.loaded,
    event.total,
    empty.loaded,
    empty.total,
    probe(() => new ProgressEvent()),
    probe(() => new ProgressEvent('x', 1)),
    ownSlots,
    probe(() => loadedGetter.call(fake))
  ].join('|');
})()
"#,
        )
        .expect("ProgressEvent WebIDL argument conversion probe should run");

    assert_eq!(
        result,
        "progress|true|false|true|1.9|NaN|0|0|throw:TypeError|throw:TypeError||throw:TypeError"
    );
}
#[test]
fn progress_event_interface_matches_webidl_property_shape() {
    let mut vm = new_storage_test_vm("https://progress-event-interface-shape.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const protoDesc = Object.getOwnPropertyDescriptor(ProgressEvent, 'prototype');
  const attrs = ['lengthComputable', 'loaded', 'total'].map(name => {
    const desc = Object.getOwnPropertyDescriptor(ProgressEvent.prototype, name);
    let throws = false;
    try { ProgressEvent.prototype[name]; } catch (error) { throws = error.name === 'TypeError'; }
    return `${name}:${desc && desc.enumerable}:${desc && desc.configurable}:${throws}`;
  }).join(',');
  let enumerable = false;
  for (const key in window) {
    if (key === 'ProgressEvent') enumerable = true;
  }
  const beforeDelete = [
    typeof ProgressEvent,
    ProgressEvent.length,
    protoDesc && protoDesc.writable,
    protoDesc && protoDesc.enumerable,
    protoDesc && protoDesc.configurable,
    ProgressEvent.prototype.constructor === ProgressEvent,
    Object.getPrototypeOf(ProgressEvent.prototype) === Event.prototype,
    attrs,
    enumerable
  ];
  const deleteResult = delete window.ProgressEvent;
  return beforeDelete.concat([
    deleteResult,
    typeof window.ProgressEvent
  ]).join('|');
})()
"#,
        )
        .expect("ProgressEvent interface shape probe should run");

    assert_eq!(
        result,
        "function|1|false|false|false|true|true|lengthComputable:true:true:true,loaded:true:true:true,total:true:true:true|false|true|undefined"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_data_url_and_loadstart_state_transitions() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-loadstart-data.test/");

    vm.eval(
        r#"
(() => {
  const first = new XMLHttpRequest();
  const events = globalThis.__xhrLoadstartEvents = [];
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  first.onloadstart = () => {
    events.push(`loadstart:${first.readyState}`);
    events.push(probe(() => first.setRequestHeader('General', 'Organa')));
    events.push(probe(() => { first.withCredentials = true; }));
    events.push(probe(() => first.send()));
    first.onloadstart = null;
    first.open('GET', 'data:,BB-8');
    first.send();
  };
  first.onload = () => events.push(`load:${first.responseText}`);
  first.open('GET', 'data:,R2-D2');
  first.send();

  const second = new XMLHttpRequest();
  second.onloadstart = () => {
    events.push(`abort-loadstart:${second.readyState}`);
    second.abort();
    events.push(`abort-after:${second.readyState}`);
  };
  second.onabort = () => events.push(`abort-event:${second.readyState}`);
  second.open('GET', 'data:,K-2SO');
  second.send();
})()
"#,
    )
    .expect("XHR data URL loadstart probe should run");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("globalThis.__xhrLoadstartEvents.join('|')")
        .expect("XHR data URL loadstart events should be readable after microtasks");

    assert_eq!(
        result,
        "loadstart:1|InvalidStateError|InvalidStateError|InvalidStateError|abort-loadstart:1|abort-event:4|abort-after:0|load:BB-8"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_data_url_loads_materialized_body() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-data-url.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__xhrDataEvents = [];
  const xhr = new XMLHttpRequest();
  xhr.onload = () => __xhrDataEvents.push(`${xhr.status}:${xhr.responseText}:${xhr.responseURL}`);
  xhr.open('GET', 'data:text/plain;base64,QkItOA==');
  xhr.send();
})()
"#,
    )
    .expect("XHR data URL setup should run");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("__xhrDataEvents.join('|')")
        .expect("XHR data URL event list should be readable");

    assert_eq!(result, "200:BB-8:data:text/plain;base64,QkItOA==");
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_queued_deliveries_keep_their_own_request_and_payload() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-pending-owner.test/");
    vm.eval(
        r#"
(() => {
  const events = globalThis.__xhrPendingOwners = [];
  const cases = [
    ["text", "", "data:,old", "data:text/plain,new", xhr => xhr.responseText],
    ["binary", "arraybuffer", "data:,old", "data:application/octet-stream;base64,AP+A",
      xhr => Array.from(new Uint8Array(xhr.response))],
    ["json", "json", "data:,old", 'data:application/json,%7B%22new%22%3Atrue%7D',
      xhr => xhr.response],
    ["failure", "", "http://xhr-pending-owner.test:1/blocked", "data:text/plain,recovered",
      xhr => xhr.responseText]
  ];
  for (const [name, responseType, oldURL, newURL, read] of cases) {
    const xhr = new XMLHttpRequest();
    xhr.onload = () => events.push([name, "load", xhr.status, read(xhr)]);
    xhr.onerror = () => events.push([name, "error"]);
    xhr.open("GET", oldURL);
    xhr.responseType = responseType;
    xhr.send();
    queueMicrotask(() => events.push([name, "marker"]));
    xhr.open("GET", newURL);
    xhr.send();
  }
})()
"#,
    )
    .expect("XHR replacements should enqueue independent outcomes");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    assert_eq!(
        vm.eval("JSON.stringify(__xhrPendingOwners)")
            .expect("XHR delivery order and response data"),
        r#"[["text","marker"],["binary","marker"],["json","marker"],["failure","marker"],["text","load",200,"new"],["binary","load",200,[0,255,128]],["json","load",200,{"new":true}],["failure","load",200,"recovered"]]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_queued_delivery_cannot_complete_an_aborted_or_reopened_request() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-pending-retirement.test/");
    vm.eval(
        r#"
(() => {
  const events = globalThis.__xhrPendingRetirement = [];
  const aborted = globalThis.__xhrPendingAborted = new XMLHttpRequest();
  aborted.onload = () => events.push("unexpected aborted load");
  aborted.onabort = () => events.push(`abort:${aborted.readyState}`);
  aborted.onloadend = () => events.push(`loadend:${aborted.readyState}`);
  aborted.open("GET", "data:,aborted");
  aborted.send();
  aborted.abort();

  const reopened = globalThis.__xhrPendingReopened = new XMLHttpRequest();
  reopened.onload = () => events.push("unexpected reopened load");
  reopened.open("GET", "data:,obsolete");
  reopened.send();
  reopened.open("GET", "data:,not-sent");
  queueMicrotask(() => events.push("checkpoint"));
})()
"#,
    )
    .expect("pending XHRs should be cancellable or reusable before delivery");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    assert_eq!(
        vm.eval(
            "JSON.stringify([__xhrPendingRetirement, \
             [__xhrPendingAborted.readyState, __xhrPendingAborted.status, __xhrPendingAborted.responseText], \
             [__xhrPendingReopened.readyState, __xhrPendingReopened.status, __xhrPendingReopened.responseText]])"
        )
        .expect("retired XHR deliveries must not change current state"),
        r#"[["abort:4","loadend:4","checkpoint"],[0,0,""],[1,0,""]]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_dispatches_download_progress_before_done() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-download-progress.test/");

    vm.eval(
        r#"
(() => {
  const xhr = new XMLHttpRequest();
  const events = globalThis.__xhrDownloadProgressEvents = [];
  xhr.addEventListener('readystatechange', () => events.push(`state:${xhr.readyState}`));
  for (const name of ['loadstart', 'progress', 'load', 'loadend']) {
    xhr.addEventListener(name, event => events.push(`${name}:${event.loaded}:${event.total}`));
  }
  xhr.open('GET', 'data:text/plain,progress');
  xhr.send();
})()
"#,
    )
    .expect("XHR download progress probe should run");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");

    assert_eq!(
        vm.eval("globalThis.__xhrDownloadProgressEvents.join('|')")
            .expect("XHR download progress events should be readable"),
        "state:1|loadstart:0:0|state:2|state:3|progress:8:8|state:4|load:8:8|loadend:8:8"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_document_csp_blocks_connect_src_and_dispatches_event() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://xhr-connect-csp.test/",
        &loader,
    );
    vm.set_response_content_security_policies(&[String::from("connect-src 'none'")]);

    vm.eval(
        r#"
(() => {
  globalThis.__xhrCspEvents = [];
  self.addEventListener("securitypolicyviolation", event => {
    __xhrCspEvents.push({
      blockedURI: event.blockedURI,
      effectiveDirective: event.effectiveDirective,
      disposition: event.disposition,
      instance: event instanceof SecurityPolicyViolationEvent
    });
  });
  globalThis.__xhrCspResult = [];
  const xhr = new XMLHttpRequest();
  xhr.onerror = () => __xhrCspResult.push(`error:${xhr.status}:${xhr.readyState}`);
  xhr.onload = () => __xhrCspResult.push("load");
  xhr.onloadend = () => __xhrCspResult.push("loadend:" + __xhrCspEvents.length);
  xhr.open("GET", "data:text/plain,blocked");
  xhr.send();
  return "scheduled";
})()
"#,
    )
    .expect("XHR CSP block setup should run");
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("JSON.stringify({events: __xhrCspEvents, result: __xhrCspResult})")
        .expect("XHR CSP result should be readable");

    assert_eq!(
        result,
        r#"{"events":[{"blockedURI":"data","effectiveDirective":"connect-src","disposition":"enforce","instance":true}],"result":["error:0:4","loadend:1"]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_document_csp_report_only_dispatches_without_blocking() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://xhr-connect-report-only.test/",
        &loader,
    );
    vm.set_response_content_security_report_only_policies(&[String::from("connect-src 'none'")]);

    vm.eval(
        r#"
(() => {
  globalThis.__xhrReportOnlyEvents = [];
  self.addEventListener("securitypolicyviolation", event => {
    __xhrReportOnlyEvents.push({
      blockedURI: event.blockedURI,
      effectiveDirective: event.effectiveDirective,
      disposition: event.disposition,
      instance: event instanceof SecurityPolicyViolationEvent
    });
  });
  globalThis.__xhrReportOnlyResult = [];
  const xhr = new XMLHttpRequest();
  xhr.onload = () => __xhrReportOnlyResult.push(`${xhr.status}:${xhr.responseText}`);
  xhr.onerror = () => __xhrReportOnlyResult.push("error");
  xhr.onloadend = () => __xhrReportOnlyResult.push("loadend:" + __xhrReportOnlyEvents.length);
  xhr.open("GET", "data:text/plain,allowed");
  xhr.send();
  return "scheduled";
})()
"#,
    )
    .expect("XHR CSP report-only setup should run");
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("JSON.stringify({events: __xhrReportOnlyEvents, result: __xhrReportOnlyResult})")
        .expect("XHR CSP report-only result should be readable");

    assert_eq!(
        result,
        r#"{"events":[{"blockedURI":"data","effectiveDirective":"connect-src","disposition":"report","instance":true}],"result":["200:allowed","loadend:1"]}"#
    );
}

#[test]
fn xml_http_request_sync_data_url_sets_response_url() {
    let mut vm = new_storage_test_vm("https://xhr-sync-data.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const xhr = new XMLHttpRequest();
  xhr.open('GET', 'data:,K-2SO', false);
  xhr.send();
  return [
    xhr.readyState,
    xhr.status,
    xhr.responseText,
    xhr.responseURL
  ].join('|');
})()
"#,
        )
        .expect("sync data URL XHR should complete synchronously");

    assert_eq!(result, "4|200|K-2SO|data:,K-2SO");
}

#[test]
fn xml_http_request_reopen_matches_sync_wpt_state_and_response_reset() {
    let mut vm = new_storage_test_vm("https://xhr-sync-reopen.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const replacedBeforeSend = new XMLHttpRequest();
  const replacedStates = [];
  replacedBeforeSend.onreadystatechange = () => replacedStates.push(replacedBeforeSend.readyState);
  replacedBeforeSend.open("GET", "data:,first");
  replacedBeforeSend.open("GET", "data:,second", false);
  replacedBeforeSend.send();

  const reopenedAfterSend = new XMLHttpRequest();
  const reopenedStates = [];
  reopenedAfterSend.onreadystatechange = () => reopenedStates.push(reopenedAfterSend.readyState);
  reopenedAfterSend.open("GET", "data:,complete", false);
  reopenedAfterSend.send();
  const completed = {
    readyState: reopenedAfterSend.readyState,
    status: reopenedAfterSend.status,
    statusText: reopenedAfterSend.statusText,
    responseText: reopenedAfterSend.responseText,
    responseURL: reopenedAfterSend.responseURL,
    hasHeaders: reopenedAfterSend.getAllResponseHeaders() !== ""
  };
  reopenedAfterSend.open("GET", "/replacement");
  const reset = {
    readyState: reopenedAfterSend.readyState,
    status: reopenedAfterSend.status,
    statusText: reopenedAfterSend.statusText,
    responseText: reopenedAfterSend.responseText,
    responseURL: reopenedAfterSend.responseURL,
    responseXML: reopenedAfterSend.responseXML,
    allHeaders: reopenedAfterSend.getAllResponseHeaders()
  };

  const pendingThenReopened = new XMLHttpRequest();
  const pendingThenReopenedStates = [];
  pendingThenReopened.onreadystatechange = () => {
    pendingThenReopenedStates.push(pendingThenReopened.readyState);
  };
  pendingThenReopened.open("GET", "data:,pending");
  pendingThenReopened.send();
  pendingThenReopened.open("GET", "data:,replacement", false);
  globalThis.__pendingThenReopened = pendingThenReopened;
  globalThis.__pendingThenReopenedStates = pendingThenReopenedStates;
  const pendingReset = {
    states: [...pendingThenReopenedStates],
    readyState: pendingThenReopened.readyState,
    status: pendingThenReopened.status,
    statusText: pendingThenReopened.statusText,
    responseText: pendingThenReopened.responseText,
    responseURL: pendingThenReopened.responseURL,
    responseXML: pendingThenReopened.responseXML,
    allHeaders: pendingThenReopened.getAllResponseHeaders()
  };
  return JSON.stringify({
    replacedStates,
    replacedResponse: replacedBeforeSend.responseText,
    reopenedStates,
    completed,
    reset,
    pendingReset
  });
})()
"#,
        )
        .expect("XHR sync reopen WPT probe should run");

    assert_eq!(
        result,
        r#"{"replacedStates":[1,4],"replacedResponse":"second","reopenedStates":[1,4,1],"completed":{"readyState":4,"status":200,"statusText":"OK","responseText":"complete","responseURL":"data:,complete","hasHeaders":true},"reset":{"readyState":1,"status":0,"statusText":"","responseText":"","responseURL":"","responseXML":null,"allHeaders":""},"pendingReset":{"states":[1],"readyState":1,"status":0,"statusText":"","responseText":"","responseURL":"","responseXML":null,"allHeaders":""}}"#
    );

    vm.eval("0")
        .expect("follow-up checkpoint should discard the canceled async XHR completion");
    let after_checkpoint = vm
        .eval(
            r#"JSON.stringify({
  states: __pendingThenReopenedStates,
  readyState: __pendingThenReopened.readyState,
  status: __pendingThenReopened.status,
  statusText: __pendingThenReopened.statusText,
  responseText: __pendingThenReopened.responseText,
  responseURL: __pendingThenReopened.responseURL,
  responseXML: __pendingThenReopened.responseXML,
  allHeaders: __pendingThenReopened.getAllResponseHeaders()
})"#,
        )
        .expect("canceled async XHR state should remain observable");
    assert_eq!(
        after_checkpoint,
        r#"{"states":[1],"readyState":1,"status":0,"statusText":"","responseText":"","responseURL":"","responseXML":null,"allHeaders":""}"#
    );
}
#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_response_text_is_empty_before_loading_state() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-response-text-state.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__xhrResponseTextStates = [];
  const xhr = new XMLHttpRequest();
  __xhrResponseTextStates.push(`initial:${xhr.responseText}`);
  xhr.onreadystatechange = () => {
    __xhrResponseTextStates.push(`${xhr.readyState}:${xhr.responseText}`);
  };
  xhr.open('GET', 'data:,TEST');
  xhr.send();
})()
"#,
    )
    .expect("XHR responseText state setup should run");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("__xhrResponseTextStates.join('|')")
        .expect("XHR responseText state log should be readable");

    assert_eq!(result, "initial:|1:|2:|3:TEST|4:TEST");
}
#[test]
fn legacy_event_initializers_apply_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://legacy-event-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const base = new Event('before');
  base.initEvent(null, { valueOf() { throw new RangeError('bubbles'); } }, true);
  const created = document.createEvent({
    toString() {
      return 'UIEvents';
    }
  });
  const ui = new UIEvent('before');
  ui.initUIEvent({ toString() { return 'ui'; } }, 1, '', null, 5.9);
  const custom = new CustomEvent('before', { detail: 'old' });
  custom.initCustomEvent(undefined, 1, '', { toString() { return 'detail-object'; } });
  const text = document.createEvent('TextEvent');
  text.initTextEvent(null, true, 0, null, undefined);
  const composition = new CompositionEvent('before');
  composition.initCompositionEvent('compose', { valueOf() { throw new RangeError('bubbles'); } }, false, window, 'data');
  const keyboard = new KeyboardEvent('keydown', {
    ctrlKey: true,
    altKey: false,
    metaKey: false,
    shiftKey: true
  });
  return [
    `${base.type}:${base.bubbles}:${base.cancelable}`,
    `${created.constructor.name}:${created instanceof UIEvent}`,
    `${ui.type}:${ui.bubbles}:${ui.cancelable}:${ui.view === null}:${ui.detail}`,
    `${custom.type}:${custom.bubbles}:${custom.cancelable}:${custom.detail}`,
    `${text.type}:${text.bubbles}:${text.cancelable}:${text.view === window}:${text.data}`,
    `${composition.type}:${composition.bubbles}:${composition.cancelable}:${composition.view === window}:${composition.data}`,
    probe(() => document.createEvent()),
    probe(() => document.createEvent(Symbol())),
    probe(() => document.createEvent({ toString() { throw new RangeError('interface'); } })),
    probe(() => document.createEvent('MissingEvent')),
    probe(() => {
      const event = new Event('x');
      event.initEvent();
    }),
    probe(() => {
      const event = new Event('x');
      event.initEvent(Symbol());
    }),
    probe(() => {
      const event = new Event('x');
      event.initEvent({ toString() { throw new RangeError('type'); } });
    }),
    probe(() => {
      const event = new UIEvent('x');
      event.initUIEvent();
    }),
    probe(() => {
      const event = new UIEvent('x');
      event.initUIEvent(Symbol());
    }),
    probe(() => {
      const event = new UIEvent('x');
      event.initUIEvent('x', false, false, window, Symbol());
    }),
    probe(() => {
      const event = document.createEvent('TextEvent');
      event.initTextEvent('x', false, false, window, Symbol());
    }),
    probe(() => {
      const event = new CompositionEvent('x');
      event.initCompositionEvent({ toString() { throw new RangeError('type'); } });
    }),
    probe(() => keyboard.getModifierState('Control')),
    probe(() => keyboard.getModifierState(null)),
    probe(() => keyboard.getModifierState()),
    probe(() => keyboard.getModifierState(Symbol()))
  ].join('|');
})()
"#,
        )
        .expect("legacy event initializer WebIDL conversion probe should run");

    assert_eq!(
        result,
        "null:true:true|UIEvent:true|ui:true:false:true:5|undefined:true:false:detail-object|null:true:false:false:undefined|compose:true:false:true:data|throw:TypeError|throw:TypeError|throw:RangeError|throw:NotSupportedError|throw:TypeError|throw:TypeError|throw:RangeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:RangeError|true|false|throw:TypeError|throw:TypeError"
    );
}

#[test]
fn composition_event_legacy_initializer_requires_type_argument() {
    let mut vm = new_storage_test_vm("https://composition-event-legacy-init.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const event = new CompositionEvent('before', { data: 'before-data' });
  let missingArgumentError = null;
  try {
    event.initCompositionEvent();
  } catch (error) {
    missingArgumentError = error && error.name;
  }
  const afterFailure = [event.type, event.data];
  event.initCompositionEvent('after');
  return JSON.stringify({
    length: CompositionEvent.prototype.initCompositionEvent.length,
    missingArgumentError,
    afterFailure,
    initialized: [
      event.type,
      event.bubbles,
      event.cancelable,
      event.data
    ]
  });
})()
"#,
        )
        .expect("legacy CompositionEvent initializer probe should evaluate");

    assert_eq!(
        result,
        r#"{"length":1,"missingArgumentError":"TypeError","afterFailure":["before","before-data"],"initialized":["after",false,false,""]}"#,
    );
}
#[test]
fn pending_network_body_stream_emits_small_chunks_before_close() {
    let mut vm = new_storage_test_vm("https://pending-stream-small-chunks.test/");
    let body_source_id = crate::network_host::new_network_body_source_id();

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            let body_owner = pending_body_owner_probe(scope);
            let stream =
                crate::network_host::pending_network_body_stream(scope, body_owner, body_source_id);
            let global = context.global(scope);
            let _ = global.set(scope, v8str(scope, "__pendingStream").into(), stream.into());
            Ok(())
        })
        .expect("pending stream should be installed");

    let initial = vm
        .eval(
            r#"
(() => {
  globalThis.__pendingStreamEvents = [];
  const reader = globalThis.__pendingStream.getReader();
  reader.read().then(({ value, done }) => {
    globalThis.__pendingStreamEvents.push(
      done ? "done" : new TextDecoder().decode(value)
    );
  });
  return JSON.stringify(globalThis.__pendingStreamEvents);
})()
"#,
        )
        .expect("pending stream read should be registered");
    assert_eq!(initial, "[]");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::network_host::enqueue_pending_network_body_chunk(
                scope,
                body_source_id,
                b"event: small\n\n".to_vec(),
            );
            Ok(())
        })
        .expect("small pending stream chunk should enqueue");

    vm.eval("''")
        .expect("next script turn should drain pending stream read reaction");

    let after_chunk = vm
        .eval("JSON.stringify(globalThis.__pendingStreamEvents)")
        .expect("pending stream read should settle");
    assert_eq!(after_chunk, r#"["event: small\n\n"]"#);
}

#[test]
fn pending_network_body_stream_buffers_future_chunks_until_next_pull() {
    let mut vm = new_storage_test_vm("https://pending-stream-backpressure.test/");
    let body_source_id = crate::network_host::new_network_body_source_id();

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            let body_owner = pending_body_owner_probe(scope);
            let stream =
                crate::network_host::pending_network_body_stream(scope, body_owner, body_source_id);
            let global = context.global(scope);
            let _ = global.set(scope, v8str(scope, "__pendingStream").into(), stream.into());
            Ok(())
        })
        .expect("pending stream should be installed");

    vm.eval(
        r#"
(() => {
  globalThis.__pendingStreamEvents = [];
  globalThis.__pendingReader = globalThis.__pendingStream.getReader();
  globalThis.__pendingReader.read().then(({ value, done }) => {
    globalThis.__pendingStreamEvents.push(
      done ? "done" : new TextDecoder().decode(value)
    );
  });
})()
"#,
    )
    .expect("first pending stream read should be registered");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let buffered_len = vm
        .renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::network_host::enqueue_pending_network_body_chunk(
                scope,
                body_source_id,
                b"first".to_vec(),
            );
            crate::network_host::enqueue_pending_network_body_chunk(
                scope,
                body_source_id,
                b"second".to_vec(),
            );
            Ok(
                crate::network_host::pending_network_body_source_buffered_len_for_test(
                    scope,
                    body_source_id,
                )
                .expect("pending body source should remain after one delivered chunk"),
            )
        })
        .expect("pending stream chunks should enqueue");
    assert_eq!(
        buffered_len,
        b"second".len(),
        "future chunks should stay in the pending source until the next pull"
    );

    vm.eval("0")
        .expect("first pending stream read reaction should drain");
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__pendingStreamEvents)")
            .expect("first pending stream event should be visible"),
        r#"["first"]"#
    );

    vm.eval(
        r#"
globalThis.__pendingReader.read().then(({ value, done }) => {
  globalThis.__pendingStreamEvents.push(
    done ? "done" : new TextDecoder().decode(value)
  );
})
"#,
    )
    .expect("second pending stream read should be registered");
    vm.eval("0")
        .expect("second pending stream read reaction should drain");
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__pendingStreamEvents)")
            .expect("second pending stream event should be visible"),
        r#"["first","second"]"#
    );
}

fn deliver_streaming_text_headers(
    vm: &mut StandaloneScriptVmHarness,
    length: usize,
) -> (u64, crate::types::NetworkBodySourceId) {
    deliver_streaming_xhr_headers(vm, length, &["text/plain; charset=utf-8"])
}

fn deliver_streaming_xhr_headers(
    vm: &mut StandaloneScriptVmHarness,
    length: usize,
    content_types: &[&str],
) -> (u64, crate::types::NetworkBodySourceId) {
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    let pending = &pending[0];
    let internal_id = pending.internal_id;
    let request_url = pending.url.clone();
    let body_source_id = crate::network_host::new_network_body_source_id();
    let response_head = moli_fetch::ResponseHead {
        final_url: request_url.clone(),
        status: 200,
        status_text: Some("Streamed message".to_owned()),
        headers: content_types
            .iter()
            .map(|value| ("Content-Type".to_owned(), value.as_bytes().to_vec()))
            .chain([("Content-Length".to_owned(), length.to_string().into_bytes())])
            .collect(),
        request_cookie_report: None,
        request_include_credentials: false,
        cookie_set_reports: Vec::new(),
        redirected: false,
        redirect_chain: Vec::new(),
        from_cache: false,
        cache_state: Default::default(),
        preload_state: Default::default(),
        network_metadata: Default::default(),
    };

    vm.start_streaming_async_subresource_fetch(crate::types::AsyncSubresourceStreamingStarted {
        capture: None,
        skip_fetch_security_validation: false,
        response_filter: None,
        internal_id,
        request_url: request_url.clone(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        body_source_id,
        head: response_head,
        network_request_headers: None,
    })
    .expect("streaming XHR headers should be delivered");
    (internal_id, body_source_id)
}

fn capture_streaming_xhr_on_disk(
    vm: &mut StandaloneScriptVmHarness,
    internal_id: u64,
    limit: usize,
) -> moli_disk_pool::DiskPool {
    let pool = moli_disk_pool::DiskPool::new(None).unwrap();
    let mut host = vm._context_host.borrow_mut();
    let mut stream = host.take_streaming_subresource_fetch(internal_id).unwrap();
    stream
        .pending
        .load
        .request_client()
        .page_network_policy()
        .network_event_subscription()
        .set_response_body_limit(limit);
    stream.body_capture = crate::types::StreamingSubresourceBody::Local(
        crate::types::SubresourceResponseBodyWriter::with_memory_limit_and_disk_pool(
            1,
            Some(pool.clone()),
        ),
    );
    host.record_streaming_subresource_fetch(stream);
    pool
}

#[test]
fn streaming_xhr_finishes_text_without_reading_the_capture() {
    let mut vm = new_storage_test_vm("https://xhr-streaming-finish.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Xhr,
        ),
    );
    vm.eval(
        r#"
        globalThis.xhr = new XMLHttpRequest();
        globalThis.events = [];
        xhr.open("GET", "/data");
        xhr.responseType = "text";
        for (const type of ["progress", "load", "loadend", "error"]) {
            xhr.addEventListener(type, e => events.push([type, xhr.readyState, e.loaded, e.total, xhr.responseText]));
        }
        xhr.send();
        "#,
    )
    .unwrap();
    let (internal_id, source) = deliver_streaming_text_headers(&mut vm, 5);
    let pool = capture_streaming_xhr_on_disk(&mut vm, internal_id, 5);

    vm.append_streaming_async_subresource_fetch_chunk(source, b"ab".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(source, b"c\xe2\x82".to_vec());
    assert_eq!(vm.eval("xhr.responseText").unwrap(), "abc");
    // The decoder already saw every byte. Make any second read of the capture fail.
    assert!(pool.diagnostics().disk_footprint_bytes > 0);
    pool.truncate_file_for_test(0).unwrap();
    vm.finish_streaming_async_subresource_fetch(internal_id, source, Ok(()))
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["progress",3,2,5,"ab"],["progress",3,5,5,"abc"],["load",4,5,5,"abc�"],["loadend",4,5,5,"abc�"]]"#
    );
    assert_eq!(vm.eval("xhr.response").unwrap(), "abc�");
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_xhr_native_text_only_spools_for_an_observer_with_room() {
    use crate::types::AsyncSubresourceFetchEvent;

    const SIZE: usize = 2 * 1024 * 1024 + 1;
    for (limit, disable_at_eof) in [(0, false), (1024, false), (SIZE, false), (SIZE, true)] {
        let server = StaticHttpServer::spawn_with_responder(
            1,
            "Content-Type: text/plain\r\nCache-Control: no-store\r\n",
            |_, _| "x".repeat(SIZE),
        )
        .await;
        let loader = static_http_loader([]);
        let pool = loader.disk_pool().unwrap();
        let subscription = loader.page_network_policy().network_event_subscription();
        subscription.set_enabled(limit != 0);
        subscription.set_response_body_limit(limit);
        let (mut vm, mut completions) =
            new_storage_test_vm_with_loader_and_resource_completion_queue(
                server.base_url().as_str(),
                &loader,
            );
        vm.eval(
            r#"
            globalThis.xhr = new XMLHttpRequest();
            globalThis.loaded = 0;
            xhr.open("GET", "/large");
            xhr.onprogress = e => loaded = e.loaded;
            xhr.send();
        "#,
        )
        .unwrap();
        let mut capture = None;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while vm.eval("xhr.readyState").unwrap() != "4" {
                assert!(completions.wait_for_arrival_without_timeout().await);
                while let Some(event) = completions.pop_next_async_subresource_event() {
                    if let AsyncSubresourceFetchEvent::StreamingStarted(started) = &event {
                        capture = started.capture.clone();
                    }
                    if disable_at_eof
                        && matches!(event, AsyncSubresourceFetchEvent::StreamingFinished(_))
                    {
                        subscription.set_enabled(false);
                        subscription.set_response_body_limit(0);
                    }
                    let activity = vm
                        .complete_async_subresource_fetch_event_body(event)
                        .unwrap();
                    vm.finish_async_subresource_body_checkpoint_for_test(activity)
                        .unwrap();
                }
            }
        })
        .await
        .expect("native XHR must reach EOF");
        assert_eq!(
            vm.eval("[xhr.responseText.length, loaded, performance.getEntriesByType('resource')[0].decodedBodySize].join(',')").unwrap(),
            format!("{SIZE},{SIZE},{SIZE}")
        );
        let body = vm
            ._context_host
            .borrow_mut()
            .take_network_output()
            .into_items()
            .find_map(|item| match item {
                crate::types::ScriptNetworkOutputItem::SubresourceBodyFinished(finished) => {
                    let crate::types::SubresourceBodyFinishedResult::Ready(body) =
                        finished.result()
                    else {
                        panic!("expected successful XHR");
                    };
                    Some(body.clone())
                }
                _ => None,
            })
            .expect("XHR should publish its terminal byte count");
        assert_eq!(body.len(), SIZE);
        assert!(
            !body.is_captured(),
            "inspector bytes must never enter the Page report"
        );
        assert_eq!(subscription.enabled(), limit != 0 && !disable_at_eof);
        let body = capture.unwrap().captured_response_body(SIZE);
        assert_eq!(body.is_captured(), limit == SIZE);
        if limit == SIZE {
            assert!(pool.diagnostics().disk_footprint_bytes > 0);
            assert_eq!(body.materialize_bytes().unwrap(), vec![b'x'; SIZE]);
        } else {
            assert_eq!(pool.diagnostics().disk_footprint_bytes, 0);
            assert_eq!(body.retained_size_bytes(), 0);
            assert!(body.materialize_bytes().is_err());
        }
        server.finish().await;
    }
}

#[test]
fn streaming_xhr_releases_the_prefix_when_the_last_observer_detaches() {
    let subscription = crate::network::NetworkEventSubscription::default();
    subscription.set_response_body_limit(32);
    let mut xhr = crate::types::XhrStreamingResponseState::new(&[], subscription.clone());
    let mut capture = crate::types::StreamingSubresourceBody::new(None, None);
    for (limit, chunk) in [(32, b"ab"), (0, b"cd"), (32, b"ef")] {
        subscription.set_response_body_limit(limit);
        xhr.append(chunk, &mut capture, || {
            crate::types::XhrStreamingDecoder::NullDocument
        });
    }
    let body = capture.finish();
    assert_eq!(body.len(), 6);
    assert!(!body.is_captured());
    assert!(xhr.finish_text(body.len()).is_some());
}

#[test]
fn streaming_xhr_uses_the_final_response_type_for_local_capture() {
    for (response_type, mime, expression, expected, captured) in [
        ("", "text/plain", "xhr.responseText", "<x/>", false),
        (
            "document",
            "text/xml",
            "xhr.response.documentElement.tagName",
            "x",
            false,
        ),
        (
            "document",
            "text/plain",
            "String(xhr.response)",
            "null",
            false,
        ),
        (
            "arraybuffer",
            "text/plain",
            "new Uint8Array(xhr.response).join(',')",
            "60,120,47,62",
            true,
        ),
        ("blob", "text/plain", "String(xhr.response.size)", "4", true),
    ] {
        let mut vm = new_storage_test_vm("https://xhr-body-demand.test/");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval("globalThis.xhr = new XMLHttpRequest(); xhr.open('GET', '/data'); xhr.send()")
            .unwrap();
        let (id, source) = deliver_streaming_xhr_headers(&mut vm, 4, &[mime]);
        let pool = capture_streaming_xhr_on_disk(&mut vm, id, 0);
        vm.eval(&format!("xhr.responseType = '{response_type}'"))
            .unwrap();
        vm.append_streaming_async_subresource_fetch_chunk(source, b"<x".to_vec());
        vm.append_streaming_async_subresource_fetch_chunk(source, b"/>".to_vec());
        vm.finish_streaming_async_subresource_fetch(id, source, Ok(()))
            .unwrap();
        assert_eq!(pool.diagnostics().disk_footprint_bytes > 0, captured);
        assert_eq!(vm.eval(expression).unwrap(), expected);
    }
}

#[test]
fn streaming_xhr_document_uses_the_effective_mime_without_rereading_the_capture() {
    let title = b"<title>\x1b$B$\x22\x1b(B</title>";
    let meta = b"<meta charset=iso-2022-jp>";
    let length = title.len() + meta.len();
    for (mime, override_mime) in [
        ("text/html", None),
        ("application/octet-stream", None),
        ("text/html", Some("text/plain")),
    ] {
        let mut vm = new_storage_test_vm("https://xhr-document-mime.test/");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval(
            r#"
            globalThis.xhr = new XMLHttpRequest();
            globalThis.events = [];
            xhr.open("GET", "/data");
            xhr.responseType = "document";
            xhr.onprogress = e => events.push(e.loaded);
            xhr.onload = e => events.push("load", e.loaded, e.total);
            xhr.send();
            "#,
        )
        .unwrap();
        let (internal_id, source) = deliver_streaming_xhr_headers(&mut vm, length, &[mime]);
        if let Some(value) = override_mime {
            vm.eval(&format!("xhr.overrideMimeType('{value}')"))
                .unwrap();
        }
        let pool = capture_streaming_xhr_on_disk(&mut vm, internal_id, length);
        vm.append_streaming_async_subresource_fetch_chunk(source, title.to_vec());
        vm.append_streaming_async_subresource_fetch_chunk(source, meta.to_vec());
        assert_eq!(
            vm.eval("xhr.response === null && xhr.responseXML === null")
                .unwrap(),
            "true"
        );
        assert!(pool.diagnostics().disk_footprint_bytes > 0);
        pool.truncate_file_for_test(0).unwrap();
        vm.finish_streaming_async_subresource_fetch(internal_id, source, Ok(()))
            .unwrap();
        assert_eq!(
            vm.eval("events.join(',')").unwrap(),
            format!("{},{length},load,{length},{length}", title.len())
        );
        assert_eq!(vm.eval("xhr.response === xhr.responseXML").unwrap(), "true");
        if override_mime.unwrap_or(mime) == "text/html" {
            assert_eq!(vm.eval("xhr.response.characterSet").unwrap(), "ISO-2022-JP");
            assert_eq!(
                vm.eval("xhr.response.querySelector('title').textContent")
                    .unwrap(),
                "あ"
            );
        } else {
            assert_eq!(vm.eval("xhr.response === null").unwrap(), "true");
        }
    }
}

#[test]
fn streaming_xhr_uses_the_final_content_type_for_response_xml() {
    let mut vm = new_storage_test_vm("https://xhr-content-types.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Xhr,
        ),
    );
    for response_type in ["", "document"] {
        for (types, override_mime, expected) in [
            (["application/xml", "text/plain"], None, "null"),
            (["text/plain", "application/xml"], None, "x"),
            (["application/xml", "text/plain"], Some("text/xml"), "x"),
        ] {
            vm.eval(&format!(
                r#"
                globalThis.xhr = new XMLHttpRequest();
                xhr.open("GET", "/data");
                xhr.responseType = "{response_type}";
                xhr.send();
                "#
            ))
            .unwrap();
            let (id, source) = deliver_streaming_xhr_headers(&mut vm, 4, &types);
            if let Some(value) = override_mime {
                vm.eval(&format!("xhr.overrideMimeType('{value}')"))
                    .unwrap();
            }
            vm.append_streaming_async_subresource_fetch_chunk(source, b"<x/>".to_vec());
            vm.finish_streaming_async_subresource_fetch(id, source, Ok(()))
                .unwrap();
            assert_eq!(
                vm.eval("xhr.responseXML && xhr.responseXML.documentElement.localName")
                    .unwrap(),
                expected,
                "type={response_type:?}, headers={types:?}, override={override_mime:?}",
            );
            if response_type.is_empty() {
                assert_eq!(vm.eval("xhr.responseText").unwrap(), "<x/>");
            } else {
                assert_eq!(vm.eval("xhr.response === xhr.responseXML").unwrap(), "true");
            }
        }
    }
}

#[test]
fn streaming_xhr_preserves_xml_encoding_and_response_type_at_eof() {
    for response_type in ["", "document"] {
        let mut vm = new_storage_test_vm("https://xhr-streaming-xml.test/");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval(&format!(
            r#"
            globalThis.xhr = new XMLHttpRequest();
            xhr.open("GET", "/data");
            xhr.responseType = "{response_type}";
            xhr.send();
            "#,
        ))
        .unwrap();
        let (internal_id, source) = deliver_streaming_text_headers(&mut vm, 8);
        vm.eval("xhr.overrideMimeType('application/xml; charset=windows-1252')")
            .unwrap();
        vm.append_streaming_async_subresource_fetch_chunk(source, b"<x>\x80".to_vec());
        vm.append_streaming_async_subresource_fetch_chunk(source, b"</x>".to_vec());
        assert_eq!(vm.eval("xhr.responseXML === null").unwrap(), "true");
        vm.finish_streaming_async_subresource_fetch(internal_id, source, Ok(()))
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([xhr.responseXML.characterSet, xhr.responseXML.documentElement.textContent])").unwrap(),
            r#"["windows-1252","€"]"#
        );
        if response_type.is_empty() {
            assert_eq!(vm.eval("xhr.responseText").unwrap(), "<x>€</x>");
        } else {
            assert_eq!(vm.eval("xhr.response === xhr.responseXML").unwrap(), "true");
        }
    }
}

#[test]
fn streaming_xhr_switches_from_blob_to_text_before_the_first_chunk() {
    let mut vm = new_storage_test_vm("https://xhr-late-response-type.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Xhr,
        ),
    );
    vm.eval(
        r#"
        globalThis.xhr = new XMLHttpRequest();
        globalThis.progress = [];
        xhr.open("GET", "/data");
        xhr.responseType = "blob";
        xhr.onprogress = event => progress.push([xhr.readyState, event.loaded, xhr.responseText, xhr.response]);
        xhr.send();
        "#,
    )
    .unwrap();
    let (internal_id, body_source_id) = deliver_streaming_text_headers(&mut vm, 7);
    assert_eq!(
        vm.eval("xhr.readyState + ':' + xhr.responseType").unwrap(),
        "2:blob"
    );
    vm.eval("xhr.responseType = 'text'").unwrap();

    let pool = capture_streaming_xhr_on_disk(&mut vm, internal_id, 0);
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"hi \xe2".to_vec());
    assert_eq!(
        vm.eval("JSON.stringify(progress)").unwrap(),
        r#"[[3,4,"hi ","hi "]]"#
    );
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"\x82\xac!".to_vec());
    assert_eq!(vm.eval("xhr.responseText").unwrap(), "hi €!");
    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .unwrap();
    assert_eq!(pool.diagnostics().disk_footprint_bytes, 0);
    assert_eq!(
        vm.eval("JSON.stringify([xhr.readyState, xhr.responseText, xhr.response])")
            .unwrap(),
        r#"[4,"hi €!","hi €!"]"#
    );
}

#[test]
fn streaming_xhr_coalesces_progress_while_publishing_partial_text_before_done() {
    let mut vm = new_storage_test_vm("https://xhr-streaming-visible.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Xhr,
        ),
    );
    vm.eval(
        r#"
globalThis.__streamingXhrEvents = [];
globalThis.__streamingXhr = new XMLHttpRequest();
__streamingXhr.onreadystatechange = () => {
  __streamingXhrEvents.push(
    `readystatechange:${__streamingXhr.readyState}:${__streamingXhr.status}:${__streamingXhr.responseText}`
  );
};
__streamingXhr.onprogress = event => {
  __streamingXhrEvents.push(
    `progress:${event.loaded}:${event.total}:${event.lengthComputable}`
  );
};
__streamingXhr.onload = () => __streamingXhrEvents.push("load");
__streamingXhr.onloadend = () => __streamingXhrEvents.push("loadend");
__streamingXhr.open("GET", "/data");
__streamingXhr.send();
"#,
    )
    .expect("streaming XHR should be intercepted");

    let (internal_id, body_source_id) = deliver_streaming_text_headers(&mut vm, 7);
    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  events: __streamingXhrEvents,
  readyState: __streamingXhr.readyState,
  status: __streamingXhr.status,
  statusText: __streamingXhr.statusText,
  responseText: __streamingXhr.responseText,
  contentType: __streamingXhr.getResponseHeader("content-type")
})"#,
        )
        .expect("XHR response head should be Web-visible"),
        r#"{"events":["readystatechange:1:0:","readystatechange:2:200:"],"readyState":2,"status":200,"statusText":"Streamed message","responseText":"","contentType":"text/plain; charset=utf-8"}"#
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"hi \xe2".to_vec());
    assert_eq!(
        vm.eval("JSON.stringify([__streamingXhr.readyState, __streamingXhr.responseText, __streamingXhrEvents])")
            .expect("first XHR body chunk should be Web-visible"),
        r#"[3,"hi ",["readystatechange:1:0:","readystatechange:2:200:","readystatechange:3:200:hi ","progress:4:7:true"]]"#
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"\x82\xac".to_vec());
    assert_eq!(
        vm.eval("JSON.stringify([__streamingXhr.readyState, __streamingXhr.responseText, __streamingXhrEvents])")
            .expect("split UTF-8 XHR body chunk should be Web-visible"),
        r#"[3,"hi €",["readystatechange:1:0:","readystatechange:2:200:","readystatechange:3:200:hi ","progress:4:7:true"]]"#,
        "a chunk inside the 50 ms gate updates responseText without exposing libcurl chunking"
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"!".to_vec());
    assert_eq!(
        vm.eval("JSON.stringify([__streamingXhr.responseText, __streamingXhrEvents.length])")
            .expect("latest coalesced XHR body chunk should be Web-visible"),
        r#"["hi €!",4]"#,
        "only the latest pending progress snapshot should remain before completion"
    );

    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("streaming XHR should finish");
    assert_eq!(
        vm.eval("JSON.stringify([__streamingXhr.readyState, __streamingXhr.status, __streamingXhr.responseText, __streamingXhrEvents.slice(-5)])")
            .expect("completed streaming XHR should be Web-visible"),
        r#"[4,200,"hi €!",["readystatechange:3:200:hi €!","progress:7:7:true","readystatechange:4:200:hi €!","load","loadend"]]"#,
        "DONE must flush the latest deferred progress before readystatechange 4"
    );
    assert_eq!(
        vm.eval("__streamingXhr.statusText").unwrap(),
        "Streamed message"
    );
    assert_eq!(
        vm.eval("__streamingXhr.open('GET', '/next'); __streamingXhr.statusText")
            .unwrap(),
        ""
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_xhr_progress_gate_can_expire_without_pending_data_and_cancel_on_reopen() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm("https://xhr-progress-gate.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Xhr,
        ),
    );
    vm.eval(
        r#"
globalThis.__xhrGate = new XMLHttpRequest();
globalThis.__xhrGateEvents = [];
__xhrGate.onprogress = event => __xhrGateEvents.push(["progress", event.loaded, __xhrGate.responseText]);
__xhrGate.onabort = () => __xhrGateEvents.push(["abort"]);
__xhrGate.onload = () => __xhrGateEvents.push(["load", __xhrGate.responseText]);
__xhrGate.open("GET", "/stream");
__xhrGate.send();
"#,
    )
    .expect("streaming XHR should be intercepted");
    let pending = vm.take_pending_subresource_fetch_infos();
    assert_eq!(pending.len(), 1);
    let request = &pending[0];
    let internal_id = request.internal_id;
    let body_source_id = crate::network_host::new_network_body_source_id();
    vm.start_streaming_async_subresource_fetch(crate::types::AsyncSubresourceStreamingStarted {
        capture: None,
        skip_fetch_security_validation: false,
        response_filter: None,
        internal_id,
        request_url: request.url.clone(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        body_source_id,
        head: moli_fetch::ResponseHead {
            request_include_credentials: false,

            final_url: request.url.clone(),
            status: 200,
            status_text: None,
            headers: vec![("Content-Type".to_owned(), b"text/plain".to_vec())],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            preload_state: Default::default(),
            network_metadata: Default::default(),
        },
        network_request_headers: None,
    })
    .expect("streaming response head");

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"a".to_vec());
    assert!(
        vm.ms_to_next_timeout().is_some(),
        "first progress starts the gate even without a deferred update"
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("a gate without pending data should expire quietly");
    assert!(vm.ms_to_next_timeout().is_none());
    assert_eq!(
        vm.eval("JSON.stringify(__xhrGateEvents)")
            .expect("first progress"),
        r#"[["progress",1,"a"]]"#
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"b".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"c".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"d".to_vec());
    assert_eq!(
        vm.eval("JSON.stringify(__xhrGateEvents)")
            .expect("coalesced progress"),
        r#"[["progress",1,"a"],["progress",2,"ab"]]"#
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("the next gate should publish only the latest snapshot");
    assert_eq!(
        vm.eval("JSON.stringify(__xhrGateEvents)")
            .expect("deferred progress"),
        r#"[["progress",1,"a"],["progress",2,"ab"],["progress",4,"abcd"]]"#
    );
    assert!(vm.ms_to_next_timeout().is_none());

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"e".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"f".to_vec());
    vm.eval("__xhrGate.abort(); __xhrGate.open('GET', 'data:,new'); __xhrGate.send();")
        .expect("abort and replace a request with deferred progress");
    vm.eval("0").expect("replacement completion checkpoint");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("an obsolete progress timer must not affect the replacement");
    assert_eq!(
        vm.eval("JSON.stringify([__xhrGate.readyState, __xhrGate.responseText, __xhrGateEvents.slice(-4)])")
            .expect("replacement response and remaining progress events"),
        r#"[4,"new",[["progress",5,"abcde"],["abort"],["progress",3,"new"],["load","new"]]]"#
    );
    assert!(vm.ms_to_next_timeout().is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_subresource_finish_preserves_response_head_cache_state() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming subresource test loader");
    let load_client = load_owner.handle();
    let mut vm = new_storage_test_vm("https://xhr-streaming-cache-state.test/");
    let internal_id = 77;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let document_url =
        Url::parse("https://xhr-streaming-cache-state.test/").expect("document URL should parse");
    let request_url = Url::parse("https://xhr-streaming-cache-state.test/cached-redirect")
        .expect("request URL should parse");
    let final_url =
        Url::parse("https://xhr-streaming-cache-state.test/data").expect("final URL should parse");
    let mut body_writer = crate::types::SubresourceResponseBodyWriter::default();
    body_writer.append(b"cached-body");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate({
            let document_url = document_url.clone();
            let request_url = request_url.clone();
            let final_url = final_url.clone();
            move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);

                let body_owner = pending_body_owner_probe(scope);
                let _stream = crate::network_host::pending_network_body_stream(
                    scope,
                    body_owner,
                    body_source_id,
                );
                let xhr = streaming_xhr_probe(scope);
                let csp = crate::network_host::WindowCspRequestContext::capture(
                    scope,
                    &context_host.borrow(),
                    crate::native_bridge::OwnerDispatchScope::Top,
                )
                .expect("streaming XHR fixture has a Document request context");

                context_host
                    .borrow_mut()
                    .record_streaming_subresource_fetch(super::StreamingSubresourceFetchState {
                        response_filter: None,
                        skip_fetch_security_validation: false,
                        pending: super::PendingSubresourceFetchState {
                            dispatch: None,
                            redirect_headers: None,
                            request_origin: moli_url::WebOrigin::from_url(&document_url),
                            info: crate::types::PendingSubresourceFetchInfo {
                                load_metadata: None,
                                internal_id,
                                network_request_handle: None,
                                frame_id: None,
                                document_url: document_url.clone(),
                                url: request_url.clone(),
                                websocket_socket_id: None,
                                method: "GET".to_owned(),
                                request_headers: Vec::new().into(),
                                request_body: None,
                                request_body_bytes: None,
                                resource_type: crate::types::SubresourceResourceType::Xhr,
                                request_cookie_report: None,
                            },
                            execution_context:
                                crate::types::PendingSubresourceExecutionContext::adapter(
                                    crate::native_bridge::OwnerDispatchScope::Top,
                                    v8::Global::new(scope, context),
                                ),
                            credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                            request_mode: moli_fetch::RequestMode::Cors,
                            network_partition_key: None,
                            policy_context: Default::default(),
                            continuation: super::PendingSubresourceContinuation::new_window_xhr(
                                v8::Global::new(scope, xhr),
                                false,
                                String::new(),
                                csp,
                            ),
                            load: crate::network::loads::resource_load_lease_for_test(
                                load_client,
                                None,
                            ),
                            deferred_request_started: false,
                            blob_url_entry: None,
                        },
                        request_url: request_url.clone(),
                        request_method: "GET".to_owned(),
                        request_headers: Vec::new().into(),
                        request_body: None,
                        body_source_id,
                        head: moli_fetch::ResponseHead {
                            request_include_credentials: false,

                            status_text: None,
                            final_url: final_url.clone(),
                            status: 200,
                            headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                            request_cookie_report: None,
                            cookie_set_reports: Vec::new(),
                            redirected: true,
                            redirect_chain: vec![moli_fetch::RedirectInfo {
                                source: moli_fetch::RedirectSource::Network,
                                from_url: request_url.clone(),
                                to_url: final_url.clone(),
                                status: 301,
                                headers: vec![(
                                    "location".to_owned(),
                                    final_url.as_str().as_bytes().to_vec(),
                                )],
                                network_extra_info_available: false,
                                request_extra_info: None,
                                dispatched_request: None,
                                response_extra_info: None,
                                redirect_has_extra_info: false,
                                request_cookie_report: None,
                                cookie_set_reports: Vec::new(),
                                from_cache: true,
                                network_metadata: Default::default(),
                            }],
                            from_cache: true,
                            cache_state: moli_fetch::ResponseCacheState::Local,
                            preload_state: Default::default(),
                            network_metadata: Default::default(),
                        },
                        network_request_headers: None,
                        body_capture: crate::types::StreamingSubresourceBody::Local(body_writer),
                        event_source_parser: None,
                        xhr_response: None,
                    });
                Ok(())
            }
        })
        .expect("streaming XHR fixture should be recorded");

    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("streaming XHR finish should record success");

    let records: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .filter_map(|item| match item {
            crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
                Some(*record)
            }
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert!(
        record.from_cache(),
        "streaming completion record must preserve final response cache state"
    );
    match record.outcome() {
        crate::types::SubresourceNetworkOutcome::Success {
            redirect_chain,
            final_url: recorded_final_url,
            ..
        } => {
            assert_eq!(recorded_final_url.as_str(), final_url.as_str());
            assert_eq!(redirect_chain.len(), 1);
            assert!(
                redirect_chain[0].from_cache,
                "streaming completion record must preserve cached redirect provenance"
            );
        }
        other => panic!("expected streaming XHR success, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn async_subresource_failure_network_error_override_preserves_fetch_rejection_message() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("async subresource failure test loader");
    let load_client = load_owner.handle();
    let mut vm = new_storage_test_vm("https://sw-non-stream-failure.test/");
    let internal_id = 91;
    let document_url =
        Url::parse("https://sw-non-stream-failure.test/").expect("document URL should parse");
    let request_url =
        Url::parse("https://sw-non-stream-failure.test/data").expect("request URL should parse");
    let rejection_message = "FetchEvent.respondWith rejected an error Response";

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate({
            let document_url = document_url.clone();
            let request_url = request_url.clone();
            move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);
                let resolver = v8::PromiseResolver::new(scope).expect("resolver should be created");
                let promise = resolver.get_promise(scope);
                let global = context.global(scope);
                let _ = global.set(
                    scope,
                    v8str(scope, "__swNonStreamFailurePromise").into(),
                    promise.into(),
                );
                let continuation = pending_fetch_continuation(
                    scope,
                    resolver,
                    &context_host.borrow(),
                    &request_url,
                );

                context_host.borrow_mut().restore_pending_subresource_fetch(
                    super::PendingSubresourceFetchState {
                        dispatch: None,
                        redirect_headers: None,
                        request_origin: moli_url::WebOrigin::from_url(&document_url),
                        info: crate::types::PendingSubresourceFetchInfo {
                            load_metadata: None,
                            internal_id,
                            network_request_handle: None,
                            frame_id: Some("FRAME-1".to_owned()),
                            document_url,
                            url: request_url.clone(),
                            websocket_socket_id: None,
                            method: "GET".to_owned(),
                            request_headers: Vec::new().into(),
                            request_body: None,
                            request_body_bytes: None,
                            resource_type: crate::types::SubresourceResourceType::Fetch,
                            request_cookie_report: None,
                        },
                        execution_context:
                            crate::types::PendingSubresourceExecutionContext::adapter(
                                crate::native_bridge::OwnerDispatchScope::Top,
                                v8::Global::new(scope, context),
                            ),
                        credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                        request_mode: moli_fetch::RequestMode::Cors,
                        network_partition_key: None,
                        policy_context: Default::default(),
                        continuation,
                        load: crate::network::loads::resource_load_lease_for_test(
                            load_client,
                            None,
                        ),
                        deferred_request_started: false,
                        blob_url_entry: None,
                    },
                );
                Ok(())
            }
        })
        .expect("pending fetch fixture should be recorded");

    vm.eval(
        r#"
globalThis.__swNonStreamFailureProbe = [];
__swNonStreamFailurePromise.then(
  () => __swNonStreamFailureProbe.push("resolved"),
  error => __swNonStreamFailureProbe.push(error.name + ":" + error.message)
);
"#,
    )
    .expect("promise observer should install");

    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id,
        request_url: request_url.clone(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        response_status_text: None,
        skip_fetch_security_validation: false,
        response_filter: None,
        network_error_text: Some(crate::network_host::FAILED_ERROR_TEXT.to_owned()),
        result: Err(rejection_message.to_owned()).into(),
    })
    .expect("async subresource failure should settle pending fetch");

    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__swNonStreamFailureProbe)")
            .expect("fetch rejection probe should evaluate"),
        format!(r#"["TypeError:{rejection_message}"]"#)
    );

    let records: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .filter_map(|item| match item {
            crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
                Some(*record)
            }
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].url(), &request_url);
    match records[0].outcome() {
        crate::types::SubresourceNetworkOutcome::Failure { error_text } => {
            assert_eq!(error_text, crate::network_host::FAILED_ERROR_TEXT);
        }
        other => panic!("expected network failure record, got {other:?}"),
    }

    assert!(
        vm._context_host
            .borrow_mut()
            .take_pending_subresource_continue_events()
            .is_empty(),
        "plain pending completion should not synthesize a continue event"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_error_records_response_started_then_body_failed() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch error test loader");
    let load_client = load_owner.handle();
    let mut vm = new_storage_test_vm("https://streaming-fetch-body-error.test/");
    let internal_id = 100;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let request_handle = crate::types::SubresourceNetworkRequestHandle::new(44);
    let request_url = Url::parse("https://streaming-fetch-body-error.test/data")
        .expect("request URL should parse");
    let final_url = Url::parse("https://streaming-fetch-body-error.test/final")
        .expect("final URL should parse");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate({
            let request_url = request_url.clone();
            let final_url = final_url.clone();
            move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);
                let resolver = v8::PromiseResolver::new(scope).expect("resolver should be created");
                let mut body_writer = crate::types::SubresourceResponseBodyWriter::default();
                body_writer.append(b"partial");
                let continuation = pending_fetch_continuation(
                    scope,
                    resolver,
                    &context_host.borrow(),
                    &request_url,
                );

                context_host
                    .borrow_mut()
                    .record_streaming_subresource_fetch(super::StreamingSubresourceFetchState {
                        response_filter: None,
                        skip_fetch_security_validation: false,
                        pending: super::PendingSubresourceFetchState {
                            dispatch: None,
                            redirect_headers: None,
                            request_origin: moli_url::WebOrigin::from_url(
                                &(Url::parse("https://streaming-fetch-body-error.test/")
                                    .expect("document URL should parse")),
                            ),
                            info: crate::types::PendingSubresourceFetchInfo {
                                load_metadata: None,
                                internal_id,
                                network_request_handle: Some(request_handle),
                                frame_id: Some("FRAME-1".to_owned()),
                                document_url: Url::parse(
                                    "https://streaming-fetch-body-error.test/",
                                )
                                .expect("document URL should parse"),
                                url: request_url.clone(),
                                websocket_socket_id: None,
                                method: "GET".to_owned(),
                                request_headers: Vec::new().into(),
                                request_body: None,
                                request_body_bytes: None,
                                resource_type: crate::types::SubresourceResourceType::Fetch,
                                request_cookie_report: None,
                            },
                            execution_context:
                                crate::types::PendingSubresourceExecutionContext::adapter(
                                    crate::native_bridge::OwnerDispatchScope::Top,
                                    v8::Global::new(scope, context),
                                ),
                            credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                            request_mode: moli_fetch::RequestMode::Cors,
                            network_partition_key: None,
                            policy_context: Default::default(),
                            continuation,
                            load: crate::network::loads::resource_load_lease_for_test(
                                load_client,
                                None,
                            ),
                            deferred_request_started: false,
                            blob_url_entry: None,
                        },
                        request_url: request_url.clone(),
                        request_method: "GET".to_owned(),
                        request_headers: Vec::new().into(),
                        request_body: None,
                        body_source_id,
                        head: moli_fetch::ResponseHead {
                            request_include_credentials: false,

                            status_text: None,
                            final_url: final_url.clone(),
                            status: 206,
                            headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                            request_cookie_report: None,
                            cookie_set_reports: Vec::new(),
                            redirected: false,
                            redirect_chain: Vec::new(),
                            from_cache: false,
                            cache_state: Default::default(),
                            preload_state: Default::default(),
                            network_metadata: Default::default(),
                        },
                        network_request_headers: None,
                        body_capture: crate::types::StreamingSubresourceBody::Local(body_writer),
                        event_source_parser: None,
                        xhr_response: None,
                    });
                Ok(())
            }
        })
        .expect("streaming fetch fixture should be recorded");

    vm.finish_streaming_async_subresource_fetch(
        internal_id,
        body_source_id,
        Err("stream aborted after partial body".to_owned()),
    )
    .expect("streaming fetch finish error should record staged network output");

    let items: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .collect();
    assert_eq!(items.len(), 2);
    match &items[0] {
        crate::types::ScriptNetworkOutputItem::SubresourceResponseStarted(response) => {
            assert_eq!(response.handle(), request_handle);
            assert_eq!(response.final_url(), &final_url);
            assert_eq!(response.status(), 206);
        }
        other => panic!("expected responseStarted item, got {other:?}"),
    }
    match &items[1] {
        crate::types::ScriptNetworkOutputItem::SubresourceBodyFinished(body) => {
            assert_eq!(body.handle(), request_handle);
            match body.result() {
                crate::types::SubresourceBodyFinishedResult::FailedWithPartialBody {
                    error_text,
                    partial_body,
                } => {
                    assert_eq!(error_text, crate::network_host::ABORTED_ERROR_TEXT);
                    assert_eq!(partial_body.diagnostic_bytes().as_ref(), b"partial");
                }
                other => panic!("expected failed body with partial payload, got {other:?}"),
            }
        }
        other => panic!("expected bodyFinished failure item, got {other:?}"),
    }

    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );
}

fn install_streaming_fetch_response_fixture(
    vm: &mut ScriptVm,
    internal_id: u64,
    body_source_id: crate::types::NetworkBodySourceId,
    request_url: Url,
    cancel_handle: moli_fetch::FetchCancelHandle,
    network_request_handle: Option<crate::types::SubresourceNetworkRequestHandle>,
    global_name: &'static str,
    load_client: crate::network::ResourceRequestClient,
) {
    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            let document_url =
                Url::parse("https://streaming-fetch-body-cancel.test/").expect("URL should parse");
            let resolver = v8::PromiseResolver::new(scope).expect("resolver should be created");
            let head = moli_fetch::ResponseHead {
                request_include_credentials: false,
                final_url: request_url.clone(),
                status: 200,
                status_text: None,
                headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                request_cookie_report: None,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            };
            let request_origin = moli_url::WebOrigin::from_url(&document_url);
            let metadata = head.fetch_metadata_with_web_security(
                &request_origin,
                moli_fetch::RequestMode::Cors,
                load_client.web_security_disabled(),
            );
            let response =
                crate::network_host::build_fetch_response_object_from_stream_with_metadata(
                    scope,
                    "GET",
                    head.clone(),
                    body_source_id,
                    &metadata,
                );
            let global = context.global(scope);
            let _ = global.set(scope, v8str(scope, global_name).into(), response.into());
            let mut continuation =
                pending_fetch_continuation(scope, resolver, &context_host.borrow(), &request_url);
            if let super::PendingSubresourceContinuation::Fetch(fetch) = &mut continuation {
                fetch.response_metadata = Some(metadata);
            }

            context_host
                .borrow_mut()
                .record_streaming_subresource_fetch(super::StreamingSubresourceFetchState {
                    response_filter: None,
                    skip_fetch_security_validation: false,
                    pending: super::PendingSubresourceFetchState {
                        dispatch: None,
                        redirect_headers: None,
                        request_origin,
                        info: crate::types::PendingSubresourceFetchInfo {
                            load_metadata: None,
                            internal_id,
                            network_request_handle,
                            frame_id: None,
                            document_url,
                            url: request_url.clone(),
                            websocket_socket_id: None,
                            method: "GET".to_owned(),
                            request_headers: Vec::new().into(),
                            request_body: None,
                            request_body_bytes: None,
                            resource_type: crate::types::SubresourceResourceType::Fetch,
                            request_cookie_report: None,
                        },
                        execution_context:
                            crate::types::PendingSubresourceExecutionContext::adapter(
                                crate::native_bridge::OwnerDispatchScope::Top,
                                v8::Global::new(scope, context),
                            ),
                        credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                        request_mode: moli_fetch::RequestMode::Cors,
                        network_partition_key: None,
                        policy_context: Default::default(),
                        continuation,
                        load: crate::network::loads::resource_load_lease_for_test(
                            load_client,
                            Some(cancel_handle),
                        ),
                        deferred_request_started: false,
                        blob_url_entry: None,
                    },
                    request_url: request_url.clone(),
                    request_method: "GET".to_owned(),
                    request_headers: Vec::new().into(),
                    request_body: None,
                    body_source_id,
                    head,
                    network_request_headers: None,
                    body_capture: crate::types::StreamingSubresourceBody::new(None, None),
                    event_source_parser: None,
                    xhr_response: None,
                });
            Ok(())
        })
        .expect("streaming fetch fixture should be recorded");
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_cancel_aborts_streaming_subresource() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch cancellation test loader");
    let load_client = load_owner.handle();
    let mut vm = new_storage_test_vm("https://streaming-fetch-body-cancel.test/");
    let internal_id = 101;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    let cancel_handle_for_state = cancel_handle.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate({
            let request_url = request_url.clone();
            move |isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, context);
                let resolver = v8::PromiseResolver::new(scope).expect("resolver should be created");
                let body_owner = pending_body_owner_probe(scope);
                let stream = crate::network_host::pending_network_body_stream(
                    scope,
                    body_owner,
                    body_source_id,
                );
                let global = context.global(scope);
                let _ = global.set(
                    scope,
                    v8str(scope, "__streamingFetchBody").into(),
                    stream.into(),
                );
                let continuation = pending_fetch_continuation(
                    scope,
                    resolver,
                    &context_host.borrow(),
                    &request_url,
                );

                context_host
                    .borrow_mut()
                    .record_streaming_subresource_fetch(super::StreamingSubresourceFetchState {
                        response_filter: None,
                        skip_fetch_security_validation: false,
                        pending: super::PendingSubresourceFetchState {
                            dispatch: None,
                            redirect_headers: None,
                            request_origin: moli_url::WebOrigin::from_url(
                                &(Url::parse("https://streaming-fetch-body-cancel.test/")
                                    .expect("document URL should parse")),
                            ),
                            info: crate::types::PendingSubresourceFetchInfo {
                                load_metadata: None,
                                internal_id,
                                network_request_handle: None,
                                frame_id: None,
                                document_url: Url::parse(
                                    "https://streaming-fetch-body-cancel.test/",
                                )
                                .expect("document URL should parse"),
                                url: request_url.clone(),
                                websocket_socket_id: None,
                                method: "GET".to_owned(),
                                request_headers: Vec::new().into(),
                                request_body: None,
                                request_body_bytes: None,
                                resource_type: crate::types::SubresourceResourceType::Fetch,
                                request_cookie_report: None,
                            },
                            execution_context:
                                crate::types::PendingSubresourceExecutionContext::adapter(
                                    crate::native_bridge::OwnerDispatchScope::Top,
                                    v8::Global::new(scope, context),
                                ),
                            credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                            request_mode: moli_fetch::RequestMode::Cors,
                            network_partition_key: None,
                            policy_context: Default::default(),
                            continuation,
                            load: crate::network::loads::resource_load_lease_for_test(
                                load_client,
                                Some(cancel_handle_for_state),
                            ),
                            deferred_request_started: false,
                            blob_url_entry: None,
                        },
                        request_url: request_url.clone(),
                        request_method: "GET".to_owned(),
                        request_headers: Vec::new().into(),
                        request_body: None,
                        body_source_id,
                        head: moli_fetch::ResponseHead {
                            request_include_credentials: false,

                            status_text: None,
                            final_url: request_url,
                            status: 200,
                            headers: vec![("content-type".to_owned(), b"text/plain".to_vec())],
                            request_cookie_report: None,
                            cookie_set_reports: Vec::new(),
                            redirected: false,
                            redirect_chain: Vec::new(),
                            from_cache: false,
                            cache_state: Default::default(),
                            preload_state: Default::default(),
                            network_metadata: Default::default(),
                        },
                        network_request_headers: None,
                        body_capture: crate::types::StreamingSubresourceBody::new(None, None),
                        event_source_parser: None,
                        xhr_response: None,
                    });
                Ok(())
            }
        })
        .expect("streaming fetch fixture should be recorded");

    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchBodyCancelProbe = [];
  globalThis.__streamingFetchBody.cancel("consumer done").then(
    () => globalThis.__streamingFetchBodyCancelProbe.push("resolved"),
    error => globalThis.__streamingFetchBodyCancelProbe.push(`rejected:${error}`)
  );
})()
"#,
    )
    .expect("streaming fetch body cancel should evaluate");

    assert!(
        cancel_handle.is_cancelled(),
        "canceling the Web-visible stream should abort the upstream fetch"
    );
    vm.eval("0")
        .expect("streaming fetch body cancel promise reaction should drain");
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchBodyCancelProbe)")
            .expect("streaming fetch body cancel probe should evaluate"),
        r#"["resolved"]"#
    );
    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );

    let items: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .collect();
    assert_eq!(items.len(), 1);
    match &items[0] {
        crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
            assert_eq!(record.url(), &request_url);
            match record.outcome() {
                crate::types::SubresourceNetworkOutcome::Failure { error_text } => {
                    assert_eq!(error_text, crate::network_host::ABORTED_ERROR_TEXT);
                }
                other => panic!("expected body cancel failure record, got {other:?}"),
            }
        }
        other => panic!("expected body cancel failure record, got {other:?}"),
    }

    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("late streaming finish after body cancel should be ignored");
    assert!(
        vm._context_host
            .borrow_mut()
            .take_network_output()
            .into_items()
            .next()
            .is_none(),
        "late streaming finish must not record a completed network response after cancel"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_cancel_records_response_started_then_body_failed() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch cancellation test loader");
    let mut vm = new_storage_test_vm("https://streaming-fetch-body-cancel.test/");
    let internal_id = 104;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_handle = crate::types::SubresourceNetworkRequestHandle::new(45);
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");
    install_streaming_fetch_response_fixture(
        &mut vm,
        internal_id,
        body_source_id,
        request_url.clone(),
        cancel_handle.clone(),
        Some(request_handle),
        "__streamingFetchResponse",
        load_owner.handle(),
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"partial".to_vec());
    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchBodyCancelNetworkProbe = [];
  globalThis.__streamingFetchResponse.body.cancel("consumer done").then(
    () => globalThis.__streamingFetchBodyCancelNetworkProbe.push("resolved"),
    error => globalThis.__streamingFetchBodyCancelNetworkProbe.push(`rejected:${error}`)
  );
})()
"#,
    )
    .expect("streaming fetch body cancel should evaluate");

    assert!(
        cancel_handle.is_cancelled(),
        "canceling the Web-visible response body should abort upstream"
    );
    vm.eval("0")
        .expect("streaming fetch body cancel promise reaction should drain");
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchBodyCancelNetworkProbe)")
            .expect("streaming fetch body cancel probe should evaluate"),
        r#"["resolved"]"#
    );

    let items: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .collect();
    assert_eq!(items.len(), 2);
    match &items[0] {
        crate::types::ScriptNetworkOutputItem::SubresourceResponseStarted(response) => {
            assert_eq!(response.handle(), request_handle);
            assert_eq!(response.final_url(), &request_url);
            assert_eq!(response.status(), 200);
        }
        other => panic!("expected responseStarted item, got {other:?}"),
    }
    match &items[1] {
        crate::types::ScriptNetworkOutputItem::SubresourceBodyFinished(body) => {
            assert_eq!(body.handle(), request_handle);
            match body.result() {
                crate::types::SubresourceBodyFinishedResult::FailedWithPartialBody {
                    error_text,
                    partial_body,
                } => {
                    assert_eq!(error_text, crate::network_host::ABORTED_ERROR_TEXT);
                    assert_eq!(partial_body.diagnostic_bytes().as_ref(), b"partial");
                }
                other => panic!("expected failed body with partial payload, got {other:?}"),
            }
        }
        other => panic!("expected bodyFinished failure item, got {other:?}"),
    }

    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );

    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("late streaming finish after body cancel should be ignored");
    assert!(
        vm._context_host
            .borrow_mut()
            .take_network_output()
            .into_items()
            .next()
            .is_none(),
        "late streaming finish must not append success after body cancel failure"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_clone_branches_both_receive_complete_body() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch clone test loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://streaming-fetch-body-cancel.test/",
        &load_owner,
    );
    let internal_id = 105;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");
    install_streaming_fetch_response_fixture(
        &mut vm,
        internal_id,
        body_source_id,
        request_url,
        cancel_handle.clone(),
        None,
        "__streamingFetchResponse",
        load_owner.handle(),
    );

    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchTeeProbe = [];
  const response = globalThis.__streamingFetchResponse;
  const clone = response.clone();
  response.text().then(
    text => globalThis.__streamingFetchTeeProbe.push(`original:${text}`),
    error => globalThis.__streamingFetchTeeProbe.push(
      `original-error:${error && error.name}:${error && error.message}`
    )
  );
  clone.text().then(
    text => globalThis.__streamingFetchTeeProbe.push(`clone:${text}`),
    error => globalThis.__streamingFetchTeeProbe.push(
      `clone-error:${error && error.name}:${error && error.message}`
    )
  );
})()
"#,
    )
    .expect("streaming fetch tee probe should evaluate");

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"AB".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"UX".to_vec());
    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("streaming fetch finish should close both clone branches");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &load_owner,
        "String(__streamingFetchTeeProbe.length === 2)",
        "true",
        "streaming_fetch_body_clone_branches_both_receive_complete_body",
    )
    .await;

    assert!(
        !cancel_handle.is_cancelled(),
        "successful tee consumption must not abort upstream"
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchTeeProbe.sort())")
            .expect("streaming fetch tee probe should evaluate"),
        r#"["clone:ABUX","original:ABUX"]"#
    );
    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_cancel_does_not_abort_live_clone_branch() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch live-clone test loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://streaming-fetch-body-cancel.test/",
        &load_owner,
    );
    let internal_id = 102;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");
    install_streaming_fetch_response_fixture(
        &mut vm,
        internal_id,
        body_source_id,
        request_url,
        cancel_handle.clone(),
        None,
        "__streamingFetchResponse",
        load_owner.handle(),
    );

    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchCloneCancelProbe = [];
  const response = globalThis.__streamingFetchResponse;
  const clone = response.clone();
  response.body.cancel("original done").then(
    () => globalThis.__streamingFetchCloneCancelProbe.push("cancel:resolved"),
    error => globalThis.__streamingFetchCloneCancelProbe.push(`cancel:rejected:${error}`)
  );
  clone.text().then(
    text => globalThis.__streamingFetchCloneCancelProbe.push(`clone:${text}`),
    error => globalThis.__streamingFetchCloneCancelProbe.push(
      `clone-error:${error && error.name}:${error && error.message}`
    )
  );
})()
"#,
    )
    .expect("streaming fetch clone cancel probe should evaluate");

    assert!(
        !cancel_handle.is_cancelled(),
        "canceling one tee branch must not abort the upstream fetch"
    );
    assert!(
        vm._context_host
            .borrow_mut()
            .take_pending_subresource_continue_events()
            .is_empty(),
        "one live clone branch should keep the streaming fetch pending"
    );

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"hello ".to_vec());
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"clone".to_vec());
    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("streaming fetch finish should close the live clone branch");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &load_owner,
        "String(__streamingFetchCloneCancelProbe.length === 2)",
        "true",
        "streaming_fetch_body_cancel_does_not_abort_live_clone_branch",
    )
    .await;

    assert!(
        !cancel_handle.is_cancelled(),
        "successful completion of the live clone branch must not abort upstream"
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchCloneCancelProbe.sort())")
            .expect("streaming fetch clone cancel probe should evaluate"),
        r#"["cancel:resolved","clone:hello clone"]"#
    );
    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_cancel_does_not_abort_live_clone_branch_on_source_error() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch clone-error test loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://streaming-fetch-body-cancel.test/",
        &load_owner,
    );
    let internal_id = 106;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");
    install_streaming_fetch_response_fixture(
        &mut vm,
        internal_id,
        body_source_id,
        request_url.clone(),
        cancel_handle.clone(),
        None,
        "__streamingFetchResponse",
        load_owner.handle(),
    );

    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchCloneErrorProbe = [];
  const response = globalThis.__streamingFetchResponse;
  const clone = response.clone();
  response.body.cancel("original done").then(
    () => globalThis.__streamingFetchCloneErrorProbe.push("cancel:resolved"),
    error => globalThis.__streamingFetchCloneErrorProbe.push(`cancel:rejected:${error}`)
  );
  clone.text().then(
    text => globalThis.__streamingFetchCloneErrorProbe.push(`clone:${text}`),
    error => globalThis.__streamingFetchCloneErrorProbe.push(
      `clone-error:${error && error.name}:${error && error.message}`
    )
  );
})()
"#,
    )
    .expect("streaming fetch clone error probe should evaluate");

    assert!(
        !cancel_handle.is_cancelled(),
        "canceling one branch must leave upstream alive for the other branch"
    );
    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"hello".to_vec());
    vm.finish_streaming_async_subresource_fetch(
        internal_id,
        body_source_id,
        Err("stream broke".to_owned()),
    )
    .expect("streaming fetch source error should error the live clone branch");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &load_owner,
        "String(__streamingFetchCloneErrorProbe.length === 2)",
        "true",
        "streaming_fetch_body_cancel_does_not_abort_live_clone_branch_on_source_error",
    )
    .await;

    assert!(
        !cancel_handle.is_cancelled(),
        "source error after one branch cancel must not report consumer cancellation upstream"
    );
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchCloneErrorProbe.sort())")
            .expect("streaming fetch clone error probe should evaluate"),
        r#"["cancel:resolved","clone-error:TypeError:stream broke"]"#
    );

    let records: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .filter_map(|item| match item {
            crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
                Some(*record)
            }
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.url(), &request_url);
    match record.outcome() {
        crate::types::SubresourceNetworkOutcome::Failure { error_text } => {
            assert_eq!(error_text, crate::network_host::ABORTED_ERROR_TEXT);
        }
        other => panic!("expected source error failure record, got {other:?}"),
    }

    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_fetch_body_cancel_aborts_after_all_clone_branches_cancel() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming fetch all-branch cancellation test loader");
    let mut vm = new_storage_test_vm("https://streaming-fetch-body-cancel.test/");
    let internal_id = 103;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let request_url = Url::parse("https://streaming-fetch-body-cancel.test/data")
        .expect("request URL should parse");
    install_streaming_fetch_response_fixture(
        &mut vm,
        internal_id,
        body_source_id,
        request_url.clone(),
        cancel_handle.clone(),
        None,
        "__streamingFetchResponse",
        load_owner.handle(),
    );

    vm.eval(
        r#"
(() => {
  globalThis.__streamingFetchAllBranchCancelProbe = [];
  const response = globalThis.__streamingFetchResponse;
  const clone = response.clone();
  response.body.cancel("original done").then(
    () => globalThis.__streamingFetchAllBranchCancelProbe.push("original:resolved"),
    error => globalThis.__streamingFetchAllBranchCancelProbe.push(`original:rejected:${error}`)
  );
  clone.body.cancel("clone done").then(
    () => globalThis.__streamingFetchAllBranchCancelProbe.push("clone:resolved"),
    error => globalThis.__streamingFetchAllBranchCancelProbe.push(`clone:rejected:${error}`)
  );
})()
"#,
    )
    .expect("streaming fetch all branch cancel probe should evaluate");

    assert!(
        cancel_handle.is_cancelled(),
        "canceling all tee branches should abort the upstream fetch"
    );
    for _ in 0..4 {
        vm.eval("0")
            .expect("streaming fetch all branch cancel reactions should drain");
    }
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__streamingFetchAllBranchCancelProbe.sort())")
            .expect("streaming fetch all branch cancel probe should evaluate"),
        r#"["clone:resolved","original:resolved"]"#
    );
    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );

    let items: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .collect();
    assert_eq!(items.len(), 1);
    match &items[0] {
        crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
            assert_eq!(record.url(), &request_url);
            match record.outcome() {
                crate::types::SubresourceNetworkOutcome::Failure { error_text } => {
                    assert_eq!(error_text, crate::network_host::ABORTED_ERROR_TEXT);
                }
                other => panic!("expected all-branch cancel failure record, got {other:?}"),
            }
        }
        other => panic!("expected all-branch cancel failure record, got {other:?}"),
    }

    vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"late".to_vec());
    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("late streaming finish after all branches cancel should be ignored");
    assert!(
        vm._context_host
            .borrow_mut()
            .take_network_output()
            .into_items()
            .next()
            .is_none(),
        "late streaming finish must not record a response after all branches cancel"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn streaming_xhr_materialization_failure_errors_body_source_before_close() {
    let load_owner =
        crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("streaming XHR materialization test loader");
    let load_client = load_owner.handle();
    let mut vm = new_storage_test_vm("https://xhr-streaming-materialize-error.test/");
    let internal_id = 99;
    let body_source_id = crate::network_host::new_network_body_source_id();
    let request_url = Url::parse("https://xhr-streaming-materialize-error.test/data")
        .expect("request URL should parse");

    let disk_pool = load_client
        .disk_pool()
        .expect("streaming XHR materialization test should have a disk pool");
    let mut body_writer =
        crate::types::SubresourceResponseBodyWriter::with_memory_limit_and_disk_pool(
            1,
            Some(disk_pool.clone()),
        );
    body_writer.append(b"hello");
    disk_pool
        .truncate_file_for_test(0)
        .expect("test should truncate the pooled body file");

    let context_ptr: *const v8::Global<v8::Context> =
        &vm.current_main_world().unwrap().context as *const _;
    let context_host = vm._context_host.clone();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(move |isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);

            let body_owner = pending_body_owner_probe(scope);
            let _stream =
                crate::network_host::pending_network_body_stream(scope, body_owner, body_source_id);
            let xhr = streaming_xhr_probe(scope);
            let csp = crate::network_host::WindowCspRequestContext::capture(
                scope,
                &context_host.borrow(),
                crate::native_bridge::OwnerDispatchScope::Top,
            )
            .expect("streaming XHR fixture has a Document request context");

            context_host
                .borrow_mut()
                .record_streaming_subresource_fetch(super::StreamingSubresourceFetchState {
                    response_filter: None,
                    skip_fetch_security_validation: false,
                    pending: super::PendingSubresourceFetchState {
                        dispatch: None,
                        redirect_headers: None,
                        request_origin: moli_url::WebOrigin::from_url(
                            &(Url::parse("https://xhr-streaming-materialize-error.test/")
                                .expect("document URL should parse")),
                        ),
                        info: crate::types::PendingSubresourceFetchInfo {
                            load_metadata: None,
                            internal_id,
                            network_request_handle: None,
                            frame_id: None,
                            document_url: Url::parse(
                                "https://xhr-streaming-materialize-error.test/",
                            )
                            .expect("document URL should parse"),
                            url: request_url.clone(),
                            websocket_socket_id: None,
                            method: "GET".to_owned(),
                            request_headers: Vec::new().into(),
                            request_body: None,
                            request_body_bytes: None,
                            resource_type: crate::types::SubresourceResourceType::Xhr,
                            request_cookie_report: None,
                        },
                        execution_context:
                            crate::types::PendingSubresourceExecutionContext::adapter(
                                crate::native_bridge::OwnerDispatchScope::Top,
                                v8::Global::new(scope, context),
                            ),
                        credentials_mode: moli_fetch::RequestCredentialsMode::SameOrigin,
                        request_mode: moli_fetch::RequestMode::Cors,
                        network_partition_key: None,
                        policy_context: Default::default(),
                        continuation: super::PendingSubresourceContinuation::new_window_xhr(
                            v8::Global::new(scope, xhr),
                            false,
                            String::new(),
                            csp,
                        ),
                        load: crate::network::loads::resource_load_lease_for_test(
                            load_client,
                            None,
                        ),
                        deferred_request_started: false,
                        blob_url_entry: None,
                    },
                    request_url: request_url.clone(),
                    request_method: "GET".to_owned(),
                    request_headers: Vec::new().into(),
                    request_body: None,
                    body_source_id,
                    head: moli_fetch::ResponseHead {
                        request_include_credentials: false,

                        status_text: None,
                        final_url: request_url,
                        status: 200,
                        headers: Vec::new(),
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        redirected: false,
                        redirect_chain: Vec::new(),
                        from_cache: false,
                        cache_state: Default::default(),
                        preload_state: Default::default(),
                        network_metadata: Default::default(),
                    },
                    network_request_headers: None,
                    body_capture: crate::types::StreamingSubresourceBody::Local(body_writer),
                    event_source_parser: None,
                    xhr_response: None,
                });
            Ok(())
        })
        .expect("streaming XHR fixture should be recorded");

    vm.finish_streaming_async_subresource_fetch(internal_id, body_source_id, Ok(()))
        .expect("streaming XHR finish should surface a network failure, not panic");

    let records: Vec<_> = vm
        ._context_host
        .borrow_mut()
        .take_network_output()
        .into_items()
        .filter_map(|item| match item {
            crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
                Some(*record)
            }
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(
        record.resource_type(),
        crate::types::SubresourceResourceType::Xhr
    );
    match record.outcome() {
        crate::types::SubresourceNetworkOutcome::Failure { error_text } => {
            assert!(
                error_text.contains("failed to materialize streaming XHR body"),
                "unexpected error text: {error_text}"
            );
        }
        other => panic!("expected streaming XHR materialization failure, got {other:?}"),
    }

    let events = vm
        ._context_host
        .borrow_mut()
        .take_pending_subresource_continue_events();
    assert_eq!(
        events,
        vec![crate::types::PendingSubresourceContinueEvent::Completed { internal_id }]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_xhr_borrowed_open_uses_object_document_base_url() {
    let server = StaticHttpServer::spawn(4).await;
    let base_url = server.base_url();
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_page_task_executor_test_vm_with_loader(
        base_url.join("page.html").unwrap().as_str(),
        &loader,
    );
    vm.exec(
        r#"
const parentBase = document.head.appendChild(document.createElement('base'));
parentBase.href = '/parent/';
globalThis.xhrBaseFrame = document.createElement('iframe');
xhrBaseFrame.srcdoc = '<!doctype html><head><base href="/child/"></head><body></body>';
document.body.appendChild(xhrBaseFrame);
"#,
        None,
    )
    .expect("parent and child XHR base fixtures should be installed");
    drain_pending_page_child_frame_work_for_test(&mut vm).await;
    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("iframe should have a live realm");
    vm.exec(
        r#"
const child = xhrBaseFrame.contentWindow;
globalThis.parentXhrOpen = XMLHttpRequest.prototype.open;
globalThis.childXhrOpen = child.XMLHttpRequest.prototype.open;
globalThis.parentBaseXhr = new XMLHttpRequest();
globalThis.childBaseXhr = new child.XMLHttpRequest();
globalThis.xhrBaseLoads = [];
globalThis.xhrBaseError = '';
function sendBaseProbe(xhr, open, input) {
  open.call(xhr, 'GET', input);
  xhr.onload = () => xhrBaseLoads.push(input);
  xhr.onerror = () => { xhrBaseError = input; };
  xhr.send();
}
sendBaseProbe(childBaseXhr, parentXhrOpen, 'parent-caller');
sendBaseProbe(parentBaseXhr, childXhrOpen, 'parent-caller');
"#,
        None,
    )
    .expect("parent caller should open XHRs with borrowed methods");
    vm.eval_in_child_default_context(
        child_context_id,
        r#"
const parent = window.parent;
function sendChildBaseProbe(xhr, open) {
  open.call(xhr, 'GET', 'child-caller');
  xhr.onload = () => parent.xhrBaseLoads.push('child-caller');
  xhr.onerror = () => { parent.xhrBaseError = 'child-caller'; };
  xhr.send();
}
sendChildBaseProbe(new parent.XMLHttpRequest(), XMLHttpRequest.prototype.open);
sendChildBaseProbe(new XMLHttpRequest(), parent.XMLHttpRequest.prototype.open);
'started';
"#,
    )
    .expect("child caller should open XHRs with borrowed methods");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "xhrBaseError || String(xhrBaseLoads.length)",
        "4",
        "XHR object document base probe",
    )
    .await;
    let mut requests = server.finish().await;
    requests.sort_by(|left, right| left.target.cmp(&right.target));
    let targets: Vec<_> = requests
        .iter()
        .map(|request| request.target.as_str())
        .collect();
    assert_eq!(
        targets,
        [
            "/child/child-caller",
            "/child/parent-caller",
            "/parent/child-caller",
            "/parent/parent-caller",
        ]
    );
}

#[test]
fn xhr_response_documents_keep_distinct_source_modification_times() {
    let environment = moli_v8_platform::ProcessEnvironmentOwner::default();
    for streaming in [false, true] {
        for (mime, response_type) in [
            ("application/xml", ""),
            ("application/xml", "document"),
            ("text/html", "document"),
        ] {
            let mut vm = new_storage_test_vm("https://xhr-document-modified.test/");
            vm.document_runtime
                .set_document_source_last_modified(Some(5_025_000.0));
            environment.set_timezone(Some("UTC")).unwrap();
            vm.set_fetch_subresource_interception(
                crate::types::SubresourceInterceptionClasses::for_resource_type(
                    crate::types::SubresourceResourceType::Xhr,
                ),
            );
            vm.eval(
                r#"
            globalThis.__modifiedXhr = new XMLHttpRequest();
            globalThis.__responseDocuments = [];
            __modifiedXhr.onload = () => __responseDocuments.push(__modifiedXhr.responseXML);
        "#,
            )
            .unwrap();
            for (header, expected) in [
                (
                    Some("Sun, 06 Nov 1994 08:49:37 GMT"),
                    Some("11/06/1994 08:49:37"),
                ),
                (
                    Some("Thu, 01 Jan 1970 00:00:00 GMT"),
                    Some("01/01/1970 00:00:00"),
                ),
                (Some("not a date"), None),
                (None, None),
            ] {
                vm.eval(&format!(
                    r#"
                __modifiedXhr.open('GET', '/response');
                __modifiedXhr.responseType = '{response_type}';
                __modifiedXhr.send();
            "#
                ))
                .unwrap();
                let pending = vm.take_pending_subresource_fetch_infos();
                assert_eq!(pending.len(), 1);
                let request = &pending[0];
                let mut headers = vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())];
                if let Some(header) = header {
                    headers.push(("lAsT-mOdIfIeD".to_owned(), header.as_bytes().to_vec()));
                }
                let head = moli_fetch::ResponseHead {
                    request_include_credentials: false,

                    final_url: request.url.clone(),
                    status: 200,
                    status_text: None,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    headers,
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    network_metadata: Default::default(),
                };
                if streaming {
                    let body_source_id = crate::network_host::new_network_body_source_id();
                    vm.start_streaming_async_subresource_fetch(
                        crate::types::AsyncSubresourceStreamingStarted {
                            capture: None,
                            internal_id: request.internal_id,
                            request_url: request.url.clone(),
                            request_method: "GET".to_owned(),
                            request_headers: Default::default(),
                            request_body: None,
                            skip_fetch_security_validation: false,
                            response_filter: None,
                            body_source_id,
                            head,
                            network_request_headers: None,
                        },
                    )
                    .unwrap();
                    for chunk in [
                        b"<html><body>".as_slice(),
                        b"response</body></html>".as_slice(),
                    ] {
                        vm.append_streaming_async_subresource_fetch_chunk(
                            body_source_id,
                            chunk.to_vec(),
                        );
                        assert_eq!(
                            vm.eval("__modifiedXhr.responseXML === null").unwrap(),
                            "true"
                        );
                    }
                    vm.finish_streaming_async_subresource_fetch(
                        request.internal_id,
                        body_source_id,
                        Ok(()),
                    )
                    .unwrap();
                } else {
                    vm.complete_async_subresource_fetch(
                        crate::types::AsyncSubresourceFetchCompletion {
                            body_is_null: None,
                            internal_id: request.internal_id,
                            request_url: request.url.clone(),
                            request_method: "GET".to_owned(),
                            request_headers: Default::default(),
                            request_body: None,
                            skip_fetch_security_validation: false,
                            response_filter: None,
                            response_status_text: None,
                            network_error_text: None,
                            result: Ok(
                                crate::protocol_types::NavigationResponse::from_head_and_body(
                                    head,
                                    "<html><body>response</body></html>".to_owned(),
                                    b"<html><body>response</body></html>".to_vec(),
                                ),
                            )
                            .into(),
                        },
                    )
                    .unwrap();
                }
                if let Some(expected) = expected {
                    assert_eq!(
                        vm.eval("__modifiedXhr.responseXML.lastModified").unwrap(),
                        expected
                    );
                } else {
                    assert_eq!(vm.eval(r#"(() => {
                    const doc = __modifiedXhr.responseXML;
                    const match = /^(\d\d)\/(\d\d)\/(\d{4}) (\d\d):(\d\d):(\d\d)$/.exec(doc.lastModified);
                    const time = Date.UTC(+match[3], +match[1] - 1, +match[2], +match[4], +match[5], +match[6]);
                    return Math.abs(Date.now() - time) < 5000;
                })()"#).unwrap(), "true", "mime={mime}, response_type={response_type}, header={header:?}");
                }
            }
            assert_eq!(
                vm.eval(
                    r#"(() => {
            const [first, second, third, fourth] = __responseDocuments;
            __modifiedXhr.abort();
            first.documentElement.remove();
            return JSON.stringify([
                first.lastModified, second.lastModified,
                document.lastModified, first !== second && third !== fourth
            ]);
        })()"#
                )
                .unwrap(),
                r#"["11/06/1994 08:49:37","01/01/1970 00:00:00","01/01/1970 01:23:45",true]"#
            );
            environment.set_timezone(Some("Asia/Shanghai")).unwrap();
            assert_eq!(
                vm.eval("__responseDocuments[0].lastModified").unwrap(),
                "11/06/1994 16:49:37"
            );
        }
    }
}

#[test]
fn xml_http_request_loadstart_orders_upload_events_and_handles_abort() {
    let mut vm = new_storage_test_vm("https://xhr-upload-start.test/");
    let result = vm
        .eval(
            r#"
JSON.stringify(["xhr", "upload", "empty"].map(abortAt => {
  const xhr = new XMLHttpRequest();
  const events = [];
  xhr.onloadstart = event => {
    events.push(`xhr-start:${event.loaded}:${event.total}:${event.lengthComputable}`);
    if (abortAt === "xhr") xhr.abort();
  };
  xhr.upload.onloadstart = event => {
    events.push(`upload-start:${event.loaded}:${event.total}:${event.lengthComputable}`);
    if (abortAt !== "xhr") xhr.abort();
  };
  for (const type of ["progress", "load", "abort", "loadend"]) {
    xhr.upload.addEventListener(type, event => events.push(
      `upload-${type}:${xhr.readyState}:${event.loaded}:${event.total}:${event.lengthComputable}`));
  }
  xhr.onabort = () => events.push(`xhr-abort:${xhr.readyState}`);
  xhr.onloadend = () => events.push(`xhr-loadend:${xhr.readyState}`);
  xhr.open("POST", "/unused");
  xhr.send(abortAt === "empty" ? "" : "é");
  events.push(`after-send:${xhr.readyState}:${xhr.status}`);
  return events;
}))
"#,
        )
        .expect("abort during either loadstart should end the pending upload");
    assert_eq!(
        result,
        r#"[["xhr-start:0:0:false","upload-abort:4:0:0:false","upload-loadend:4:0:0:false","xhr-abort:4","xhr-loadend:4","after-send:0:0"],["xhr-start:0:0:false","upload-start:0:2:true","upload-abort:4:0:0:false","upload-loadend:4:0:0:false","xhr-abort:4","xhr-loadend:4","after-send:0:0"],["xhr-start:0:0:false","upload-start:0:0:true","upload-abort:4:0:0:false","upload-loadend:4:0:0:false","xhr-abort:4","xhr-loadend:4","after-send:0:0"]]"#
    );
}

#[test]
fn xml_http_request_upload_listener_flag_is_captured_before_loadstart() {
    let mut vm = new_storage_test_vm("https://xhr-upload-listeners.test/");
    let result = vm
        .eval(
            r#"
["none", "removed", "cleared", "signal", "custom", "handler", "getter"].map(mode => {
  const xhr = new XMLHttpRequest();
  const upload = xhr.upload;
  const listener = () => {};
  const events = [];
  if (mode === "removed") {
    upload.addEventListener("custom", listener);
    upload.removeEventListener("custom", listener);
  } else if (mode === "cleared") {
    upload.onprogress = listener;
    upload.onprogress = null;
  } else if (mode === "signal") {
    const controller = new AbortController();
    upload.addEventListener("custom", listener, {signal: controller.signal});
    controller.abort();
  } else if (mode === "custom") {
    upload.addEventListener("custom", {handleEvent() {}});
  } else if (mode === "handler") {
    upload.onprogress = listener;
  } else if (mode === "getter") {
    Object.defineProperty(upload, "onprogress", {get() {throw new Error("public handler read");}});
  }
  xhr.onloadstart = () => {
    upload.onloadstart = event => {
      events.push(`${event.loaded}:${event.total}`);
      xhr.abort();
    };
  };
  xhr.open("POST", "/unused");
  xhr.send("é");
  xhr.abort();
  return `${mode}:${events.join()}`;
}).join("|")
"#,
        )
        .expect("only listeners registered before send should enable upload events");
    assert_eq!(
        result,
        "none:|removed:|cleared:|signal:|custom:0:2|handler:0:2|getter:"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_upload_loadstart_preserves_reopened_request() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-upload-reopen.test/");
    vm.eval(
        r#"
(() => {
  const xhr = new XMLHttpRequest();
  const events = globalThis.__xhrUploadReopenEvents = [];
  xhr.onloadstart = () => events.push(`xhr-start:${xhr.readyState}`);
  xhr.upload.onloadstart = event => {
    events.push(`upload-start:${event.loaded}:${event.total}`);
    xhr.open("GET", "data:text/plain,replacement");
    xhr.send();
    events.push(`after-reopen:${xhr.readyState}`);
  };
  for (const type of ["progress", "load", "abort", "loadend"]) {
    xhr.upload.addEventListener(type, () => events.push(`unexpected-upload-${type}`));
  }
  xhr.onload = () => events.push(`load:${xhr.responseText}`);
  xhr.onloadend = () => events.push(`loadend:${xhr.readyState}`);
  xhr.open("POST", "/unused");
  xhr.send("é");
})()
"#,
    )
    .expect("upload loadstart should be able to reopen and send another request");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    assert_eq!(
        vm.eval("__xhrUploadReopenEvents.join('|')")
            .expect("replacement request event trace"),
        "xhr-start:1|upload-start:0:2|xhr-start:1|after-reopen:1|load:replacement|loadend:4"
    );
}

#[test]
fn xml_http_request_document_response_requires_an_eligible_mime_and_well_formed_xml() {
    for streaming in [false, true] {
        for response_type in ["", "document"] {
            for (mime, source, xml_root) in [
                (None, "<x/>", Some("x")),
                (Some("bogus"), "<x/>", Some("x")),
                (Some("video/custom+xml"), "<x/>", Some("x")),
                (Some("text/plain;+xml"), "<x/>", None),
                (Some("application/xml"), "", None),
                (Some("application/xml"), "<!--no root-->", None),
                (Some("application/xml"), "<x><y></x></y>", None),
                (Some("application/xml"), "<p:x/>", None),
                (
                    Some("application/xml"),
                    "<parsererror xmlns='http://www.w3.org/1999/xhtml'>author text</parsererror>",
                    Some("parsererror"),
                ),
                (
                    Some("text/html"),
                    "<p>html",
                    (response_type == "document").then_some("html"),
                ),
            ] {
                let mut vm = new_storage_test_vm("https://xhr-document-eligibility.test/");
                vm.set_fetch_subresource_interception(
                    crate::types::SubresourceInterceptionClasses::for_resource_type(
                        crate::types::SubresourceResourceType::Xhr,
                    ),
                );
                vm.eval(&format!(
                    r#"globalThis.__documentXhr = new XMLHttpRequest();
                    __documentXhr.open('GET', '/response');
                    __documentXhr.responseType = '{response_type}';
                    __documentXhr.send();"#
                ))
                .expect("intercept XHR before response delivery");
                let pending = vm.take_pending_subresource_fetch_infos();
                assert_eq!(pending.len(), 1);
                let request = &pending[0];
                let head = moli_fetch::ResponseHead {
                    request_include_credentials: false,

                    status_text: None,
                    final_url: request.url.clone(),
                    status: 200,
                    headers: mime
                        .map(|mime| vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())])
                        .unwrap_or_default(),
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                };
                if streaming {
                    let body_source_id = crate::network_host::new_network_body_source_id();
                    vm.start_streaming_async_subresource_fetch(
                        crate::types::AsyncSubresourceStreamingStarted {
                            capture: None,
                            skip_fetch_security_validation: false,
                            response_filter: None,
                            internal_id: request.internal_id,
                            request_url: request.url.clone(),
                            request_method: "GET".to_owned(),
                            request_headers: Default::default(),
                            request_body: None,
                            body_source_id,
                            head,
                            network_request_headers: None,
                        },
                    )
                    .expect("deliver response headers");
                    for chunk in source.as_bytes().chunks(5) {
                        vm.append_streaming_async_subresource_fetch_chunk(
                            body_source_id,
                            chunk.to_vec(),
                        );
                        assert_eq!(
                            vm.eval("__documentXhr.responseXML === null").unwrap(),
                            "true"
                        );
                    }
                    vm.finish_streaming_async_subresource_fetch(
                        request.internal_id,
                        body_source_id,
                        Ok(()),
                    )
                    .expect("finish document response");
                } else {
                    let context_ptr: *const v8::Global<v8::Context> =
                        &vm.current_main_world().unwrap().context;
                    vm.renderer_document_isolate
                        .with_entered_renderer_document_isolate(move |isolate| {
                            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                            let scope = &mut scope.init();
                            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
                            let scope = &mut v8::ContextScope::new(scope, context);
                            let xhr = context
                                .global(scope)
                                .get(scope, v8str(scope, "__documentXhr").into())
                                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
                                .unwrap();
                            crate::network_host::apply_xhr_response_body_source(
                                scope,
                                xhr,
                                head,
                                moli_fetch::ResponseBody::materialized_bytes(
                                    source.as_bytes().to_vec(),
                                ),
                            );
                            Ok(())
                        })
                        .expect("deliver buffered document response");
                }
                let result = vm.eval(r#"(() => {
                    const xhr = __documentXhr;
                    const doc = xhr.responseXML;
                    const root = doc && doc.documentElement.localName;
                    const stable = doc === xhr.responseXML;
                    const response = xhr.responseType === 'document'
                        ? xhr.response === doc : xhr.responseText === xhr.response;
                    const readyState = xhr.readyState;
                    xhr.open('GET', '/next');
                    return JSON.stringify([readyState, root, stable, response,
                        xhr.responseXML === null, doc === null || doc.documentElement.localName === root]);
                })()"#).expect("read document response and reopen XHR");
                assert_eq!(
                    result,
                    serde_json::json!([4, xml_root, true, true, true, true]).to_string(),
                    "streaming={streaming}, response_type={response_type}, mime={mime:?}, source={source:?}"
                );
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn xml_http_request_queued_document_response_uses_parsed_overrides_and_xml_errors() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-queued-document.test/");
    vm.eval(r#"globalThis.__queuedDocumentResults = [];
        for (const responseType of ['', 'document']) {
            for (const override of [null, 'bogus', '']) {
                for (const source of ['', '<x><y></x>', '<parsererror/>']) {
                    const xhr = new XMLHttpRequest();
                    xhr.open('GET', 'data:application/xml,' + encodeURIComponent(source));
                    xhr.responseType = responseType;
                    if (override !== null) xhr.overrideMimeType(override);
                    xhr.onload = () => {
                        const doc = xhr.responseXML;
                        __queuedDocumentResults.push([
                            responseType, override, source, xhr.status,
                            doc && doc.documentElement.localName,
                            responseType === 'document' ? xhr.response === doc : xhr.response === source,
                        ]);
                    };
                    xhr.send();
                }
            }
        }"#).expect("enqueue asynchronous data URL responses");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("queued local XHR networking tasks should complete");
    let result = vm
        .eval("JSON.stringify(__queuedDocumentResults)")
        .expect("drain queued responses");
    let mut expected = Vec::new();
    for response_type in ["", "document"] {
        for override_mime in [None, Some("bogus"), Some("")] {
            for source in ["", "<x><y></x>", "<parsererror/>"] {
                let xml_root = (override_mime.is_none() && source == "<parsererror/>")
                    .then_some("parsererror");
                expected.push(serde_json::json!([
                    response_type,
                    override_mime,
                    source,
                    200,
                    xml_root,
                    true
                ]));
            }
        }
    }
    assert_eq!(result, serde_json::to_string(&expected).unwrap());
}

#[test]
fn xhr_open_inactive_document_errors_use_the_invoked_method_realm() {
    for callee_is_child in [false, true] {
        for retire_during_conversion in [false, true] {
            let mut vm = new_parsed_test_vm(
                "https://xhr-open-exception-realm.test/",
                "<!doctype html><body><iframe id='xhr-owner'></iframe></body>",
            );
            materialize_single_child_default_realm_for_test(&mut vm, "XHR exception realm");
            let result = vm
                .eval(&format!(
                    r#"
(() => {{
  const frame = document.getElementById('xhr-owner');
  const owner = frame.contentWindow;
  const xhr = new owner.XMLHttpRequest();
  const callee = {callee_is_child} ? owner : window;
  const open = callee.XMLHttpRequest.prototype.open;
  const expectedPrototype = callee.DOMException.prototype;
  let conversions = 0;
  const url = {{toString() {{
    conversions++;
    if ({retire_during_conversion}) frame.remove();
    return '/resource';
  }}}};
  if (!{retire_during_conversion}) frame.remove();
  let caught;
  try {{ open.call(xhr, 'GET', url); }} catch (error) {{ caught = error; }}
  return JSON.stringify([
    caught && caught.name, caught && caught.code,
    !!caught && Object.getPrototypeOf(caught) === expectedPrototype,
    conversions, xhr.readyState
  ]);
}})()
"#
                ))
                .expect("retired XHR owner probe should run");
            assert_eq!(
                result, r#"["InvalidStateError",11,true,1,0]"#,
                "callee_is_child={callee_is_child}, retire_during_conversion={retire_during_conversion}",
            );
        }
    }
}

#[test]
fn xhr_open_live_document_errors_use_the_invoked_method_realm() {
    let mut vm = new_parsed_test_vm(
        "https://xhr-open-live-exception-realm.test/",
        "<!doctype html><body><iframe id='xhr-owner'></iframe></body>",
    );
    materialize_single_child_default_realm_for_test(&mut vm, "live XHR exception realm");
    let result = vm.eval(r#"
(() => {
  const child = document.getElementById('xhr-owner').contentWindow;
  for (const callee of [window, child]) {
    for (const owner of [window, child]) {
      const xhr = new owner.XMLHttpRequest();
      xhr.timeout = 1;
      let caught;
      try {
        callee.XMLHttpRequest.prototype.open.call(xhr, 'GET', 'https://example.test/resource', false);
      } catch (error) { caught = error; }
      if (!caught || caught.name !== 'InvalidAccessError' || caught.code !== 15 ||
          Object.getPrototypeOf(caught) !== callee.DOMException.prototype || xhr.readyState !== 0) {
        throw new Error('synchronous open errors must retain the method realm and unopened state');
      }
    }
  }
  return 'ok';
})()
"#).expect("live XHR exception realm probe should run");
    assert_eq!(result, "ok");
}

#[test]
fn xml_http_request_rewrites_only_utf8_text_body_charsets() {
    let mut vm = new_storage_test_vm("https://xhr-body-preparation.test/");
    vm.eval(r#"globalThis.__xhrBodyFixtures = (() => {
                    const ordinaryElement = document.createElement('div');
                    ordinaryElement.toString = () => 'element text';
                    const spoof = {nodeType: 9, toString() { return 'ordinary text'; }};
                    const form = new FormData();
                    const xhr = new XMLHttpRequest();
                    xhr.open('POST', '/');
                    xhr.setRequestHeader('Content-Type', 'Text/Plain; Charset=ASCII;keep="alpha;beta"');
                    return [xhr, [
                        [ordinaryElement, 'element text', 'text/plain;charset=UTF-8', true],
                        [spoof, 'ordinary text', 'text/plain;charset=UTF-8', true],
                        ['caf\u00e9\ud800', 'caf\u00e9\ufffd', 'text/plain;charset=UTF-8', true],
                        ['', '', 'text/plain;charset=UTF-8', true],
                        [new URLSearchParams({q: 'caf\u00e9'}), 'q=caf%C3%A9', 'application/x-www-form-urlencoded;charset=UTF-8', true],
                        [new Blob(['bytes'], {type: 'text/plain;charset=ascii'}), 'bytes', 'text/plain;charset=ascii', false],
                        [new Uint8Array([65, 66]), 'AB', null, false],
                        [null, null, null, false],
                        [form, undefined, undefined, false],
                    ]];
                })()"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let fixtures = global
            .get(scope, crate::util::v8str(scope, "__xhrBodyFixtures").into())
            .unwrap();
        let fixtures = v8::Local::<v8::Array>::try_from(fixtures).expect("body fixture array");
        let xhr_value = fixtures.get_index(scope, 0).expect("xhr fixture");
        let xhr = v8::Local::<v8::Object>::try_from(xhr_value).expect("xhr object");
        let cases_value = fixtures.get_index(scope, 1).expect("body cases");
        let cases = v8::Local::<v8::Array>::try_from(cases_value).expect("body cases array");
        for index in 0..cases.length() {
            let case = cases.get_index(scope, index).expect("body case");
            let case = v8::Local::<v8::Array>::try_from(case).expect("body case array");
            let body = case.get_index(scope, 0).expect("body value");
            let prepared = crate::network_host::prepare_xhr_send_body(scope, body)
                .expect("prepare body without observing Document properties");
            let expected_bytes = case.get_index(scope, 1).expect("expected bytes");
            let expected_type = case.get_index(scope, 2).expect("expected type");
            let rewrite = case.get_index(scope, 3).expect("charset policy").is_true();
            if expected_bytes.is_null() {
                assert!(prepared.body.is_none());
            } else if !expected_bytes.is_undefined() {
                let expected = expected_bytes
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.body.as_deref(),
                    Some(expected.as_bytes()),
                    "case {index}"
                );
            }
            if expected_type.is_null() {
                assert!(prepared.default_content_type.is_none());
            } else if !expected_type.is_undefined() {
                let expected = expected_type
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.default_content_type.as_deref(),
                    Some(expected.as_str()),
                    "case {index}"
                );
            }
            let headers = crate::network_host::xhr_author_request_headers(scope, xhr, &prepared);
            assert_eq!(
                headers,
                [(
                    "Content-Type".to_owned(),
                    if rewrite {
                        "text/plain;charset=UTF-8;keep=\"alpha;beta\"".to_owned()
                    } else {
                        "Text/Plain; Charset=ASCII;keep=\"alpha;beta\"".to_owned()
                    }
                )],
                "case {index}"
            );
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn xml_http_request_serializes_native_document_bodies_without_public_properties() {
    let mut vm = new_storage_test_vm("https://xhr-body-preparation.test/");
    vm.eval(r#"globalThis.__xhrBodyFixtures = (() => {
                    const xml = document.implementation.createDocument('urn:test', 'root');
                    xml.documentElement.textContent = 'caf\u00e9\ud800';
                    const html = document.implementation.createHTMLDocument();
                    html.body.innerHTML = '<p>caf\u00e9 &amp;<br></p><template><b>x</b></template>';
                    const empty = document.implementation.createDocument(null, null);
                    const bogus = document.implementation.createDocument(null, null);
                    const element = bogus.createElement('test:test');
                    element.setAttribute('x', '\ud800');
                    bogus.appendChild(element);
                    const xhtml = new DOMParser().parseFromString('<html xmlns="http://www.w3.org/1999/xhtml"><br/></html>', 'application/xhtml+xml');
                    for (const doc of [xml, html, empty, bogus, xhtml]) {
                        Object.defineProperties(doc, {
                            toString: {value() { throw new Error('Document toString'); }},
                            contentType: {get() { throw new Error('Document contentType'); }},
                            nodeType: {get() { throw new Error('Document nodeType'); }},
                        });
                    }
                    const ordinaryElement = document.createElement('div');
                    ordinaryElement.toString = () => 'element text';
                    const spoof = {nodeType: 9, toString() { return 'ordinary text'; }};
                    const form = new FormData();
                    const xhr = new XMLHttpRequest();
                    xhr.open('POST', '/');
                    xhr.setRequestHeader('Content-Type', 'Text/Plain; Charset=ASCII;keep="alpha;beta"');
                    return [xhr, [
                        [xml, '<root xmlns="urn:test">caf\u00e9\ufffd</root>', 'application/xml;charset=UTF-8', true],
                        [html, '<!DOCTYPE html><html><head></head><body><p>caf\u00e9 &amp;<br></p><template><b>x</b></template></body></html>', 'text/html;charset=UTF-8', true],
                        [empty, '', 'application/xml;charset=UTF-8', true],
                        [bogus, '<test:test x="\ufffd"/>', 'application/xml;charset=UTF-8', true],
                        [xhtml, '<html xmlns="http://www.w3.org/1999/xhtml"><br /></html>', 'application/xml;charset=UTF-8', true],
                        [ordinaryElement, 'element text', 'text/plain;charset=UTF-8', true],
                        [spoof, 'ordinary text', 'text/plain;charset=UTF-8', true],
                        ['caf\u00e9\ud800', 'caf\u00e9\ufffd', 'text/plain;charset=UTF-8', true],
                        ['', '', 'text/plain;charset=UTF-8', true],
                        [new URLSearchParams({q: 'caf\u00e9'}), 'q=caf%C3%A9', 'application/x-www-form-urlencoded;charset=UTF-8', true],
                        [new Blob(['bytes'], {type: 'text/plain;charset=ascii'}), 'bytes', 'text/plain;charset=ascii', false],
                        [new Uint8Array([65, 66]), 'AB', null, false],
                        [null, null, null, false],
                        [form, undefined, undefined, false],
                    ]];
                })(); 'ready'"#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let fixtures = global
            .get(scope, crate::util::v8str(scope, "__xhrBodyFixtures").into())
            .unwrap();
        let fixtures = v8::Local::<v8::Array>::try_from(fixtures).expect("body fixture array");
        let xhr_value = fixtures.get_index(scope, 0).expect("xhr fixture");
        let xhr = v8::Local::<v8::Object>::try_from(xhr_value).expect("xhr object");
        let cases_value = fixtures.get_index(scope, 1).expect("body cases");
        let cases = v8::Local::<v8::Array>::try_from(cases_value).expect("body cases array");
        for index in 0..cases.length() {
            let case = cases.get_index(scope, index).expect("body case");
            let case = v8::Local::<v8::Array>::try_from(case).expect("body case array");
            let body = case.get_index(scope, 0).expect("body value");
            let prepared = crate::network_host::prepare_xhr_send_body(scope, body)
                .expect("prepare body without observing Document properties");
            let expected_bytes = case.get_index(scope, 1).expect("expected bytes");
            let expected_type = case.get_index(scope, 2).expect("expected type");
            let rewrite = case.get_index(scope, 3).expect("charset policy").is_true();
            if expected_bytes.is_null() {
                assert!(prepared.body.is_none());
            } else if !expected_bytes.is_undefined() {
                let expected = expected_bytes
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.body.as_deref(),
                    Some(expected.as_bytes()),
                    "case {index}"
                );
            }
            if expected_type.is_null() {
                assert!(prepared.default_content_type.is_none());
            } else if !expected_type.is_undefined() {
                let expected = expected_type
                    .to_string(scope)
                    .unwrap()
                    .to_rust_string_lossy(scope);
                assert_eq!(
                    prepared.default_content_type.as_deref(),
                    Some(expected.as_str()),
                    "case {index}"
                );
            }
            let headers = crate::network_host::xhr_author_request_headers(scope, xhr, &prepared);
            assert_eq!(
                headers,
                [(
                    "Content-Type".to_owned(),
                    if rewrite {
                        "text/plain;charset=UTF-8;keep=\"alpha;beta\"".to_owned()
                    } else {
                        "Text/Plain; Charset=ASCII;keep=\"alpha;beta\"".to_owned()
                    }
                )],
                "case {index}"
            );
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn xhr_bodyless_upload_abort_has_no_upload_events_in_window() {
    let mut vm = new_storage_test_vm("https://xhr-bodyless-upload.test/");
    let result = vm
        .eval(concat!(
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/xhr-bodyless-upload.js"
            )),
            "\nprobeBodylessXhrUpload();"
        ))
        .expect("a missing body must be upload-complete before XHR loadstart callbacks");
    assert_eq!(result, "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn xhr_bodyless_upload_reentrant_get_replaces_aborted_post_upload() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://xhr-bodyless-reentry.test/");
    vm.eval(
        r#"
const xhr = new XMLHttpRequest();
const events = globalThis.__bodylessReentry = [];
let restarted = false;
xhr.onreadystatechange = () => {
  if (xhr.readyState === 4 && !restarted) {
    restarted = true;
    events.push(`abort-ready:${xhr.readyState}`);
    xhr.open('GET', 'data:text/plain,replacement');
    events.push(`reopened:${xhr.readyState}`);
    xhr.send(null);
  }
};
xhr.onloadstart = () => {
  events.push(`loadstart:${xhr.readyState}`);
  if (!restarted) {
    xhr.abort();
    events.push(`after-abort:${xhr.readyState}`);
  }
};
xhr.upload.onabort = () => events.push(`upload-abort:${xhr.readyState}`);
xhr.upload.onloadend = () => events.push(`upload-loadend:${xhr.readyState}`);
xhr.onabort = () => events.push(`abort:${xhr.readyState}`);
xhr.onload = () => events.push(`load:${xhr.readyState}:${xhr.responseText}`);
xhr.open('POST', '/unused');
xhr.send('payload');
"#,
    )
    .expect("abort readystatechange should admit the replacement GET");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("the replacement response should finish through Networking tasks");
    assert_eq!(
        vm.eval("__bodylessReentry.join('|')").unwrap(),
        "loadstart:1|abort-ready:4|reopened:1|loadstart:1|abort:1|after-abort:1|load:4:replacement"
    );
}

#[test]
fn xhr_streamed_response_documents_keep_distinct_source_modification_times() {
    let environment = moli_v8_platform::ProcessEnvironmentOwner::default();
    for (mime, response_type) in [
        ("application/xml", ""),
        ("application/xml", "document"),
        ("text/html", "document"),
    ] {
        let mut vm = new_storage_test_vm("https://xhr-document-modified.test/");
        vm.document_runtime
            .set_document_source_last_modified(Some(5_025_000.0));
        environment.set_timezone(Some("UTC")).unwrap();
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval(
            r#"
            globalThis.__modifiedXhr = new XMLHttpRequest();
            globalThis.__responseDocuments = [];
            __modifiedXhr.onload = () => __responseDocuments.push(__modifiedXhr.responseXML);
        "#,
        )
        .unwrap();
        for (header, expected) in [
            (
                Some("Sun, 06 Nov 1994 08:49:37 GMT"),
                Some("11/06/1994 08:49:37"),
            ),
            (
                Some("Thu, 01 Jan 1970 00:00:00 GMT"),
                Some("01/01/1970 00:00:00"),
            ),
            (Some("not a date"), None),
            (None, None),
        ] {
            vm.eval(&format!(
                r#"
                __modifiedXhr.open('GET', '/response');
                __modifiedXhr.responseType = '{response_type}';
                __modifiedXhr.send();
            "#
            ))
            .unwrap();
            let pending = vm.take_pending_subresource_fetch_infos();
            assert_eq!(pending.len(), 1);
            let request = &pending[0];
            let mut headers = vec![("Content-Type".to_owned(), mime.as_bytes().to_vec())];
            if let Some(header) = header {
                headers.push(("lAsT-mOdIfIeD".to_owned(), header.as_bytes().to_vec()));
            }
            let body_source_id = crate::network_host::new_network_body_source_id();
            vm.start_streaming_async_subresource_fetch(
                crate::types::AsyncSubresourceStreamingStarted {
                    capture: None,
                    internal_id: request.internal_id,
                    request_url: request.url.clone(),
                    request_method: "GET".to_owned(),
                    request_headers: Default::default(),
                    request_body: None,
                    skip_fetch_security_validation: false,
                    response_filter: None,
                    body_source_id,
                    head: moli_fetch::ResponseHead {
                        final_url: request.url.clone(),
                        status: 200,
                        status_text: None,
                        headers,
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        redirected: false,
                        redirect_chain: Vec::new(),
                        from_cache: false,
                        cache_state: Default::default(),

                        network_metadata: Default::default(),
                    },
                    network_request_headers: None,
                },
            )
            .unwrap();
            for chunk in [
                b"<html><body>".as_slice(),
                b"response</body></html>".as_slice(),
            ] {
                vm.append_streaming_async_subresource_fetch_chunk(body_source_id, chunk.to_vec());
                assert_eq!(
                    vm.eval("__modifiedXhr.responseXML === null").unwrap(),
                    "true"
                );
            }
            vm.finish_streaming_async_subresource_fetch(
                request.internal_id,
                body_source_id,
                Ok(()),
            )
            .unwrap();
            if let Some(expected) = expected {
                assert_eq!(
                    vm.eval("__modifiedXhr.responseXML.lastModified").unwrap(),
                    expected
                );
            } else {
                assert_eq!(vm.eval(r#"(() => {
                    const doc = __modifiedXhr.responseXML;
                    const match = /^(\d\d)\/(\d\d)\/(\d{4}) (\d\d):(\d\d):(\d\d)$/.exec(doc.lastModified);
                    const time = Date.UTC(+match[3], +match[1] - 1, +match[2], +match[4], +match[5], +match[6]);
                    return Math.abs(Date.now() - time) < 5000;
                })()"#).unwrap(), "true", "mime={mime}, response_type={response_type}, header={header:?}");
            }
        }
        assert_eq!(
            vm.eval(
                r#"(() => {
            const [first, second, third, fourth] = __responseDocuments;
            __modifiedXhr.abort();
            first.documentElement.remove();
            return JSON.stringify([
                first.lastModified, second.lastModified,
                document.lastModified, first !== second && third !== fourth
            ]);
        })()"#
            )
            .unwrap(),
            r#"["11/06/1994 08:49:37","01/01/1970 00:00:00","01/01/1970 01:23:45",true]"#
        );
        environment.set_timezone(Some("Asia/Shanghai")).unwrap();
        assert_eq!(
            vm.eval("__responseDocuments[0].lastModified").unwrap(),
            "11/06/1994 16:49:37"
        );
}

#[test]
fn xhr_upload_microtask_can_replace_an_already_ready_timeout() {
    for replacement in [0, 10_000] {
        let mut vm = new_storage_test_vm("https://xhr-upload-ready-timeout.test/");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::Xhr,
            ),
        );
        vm.eval(&format!(
            r#"
globalThis.xhr = new XMLHttpRequest();
globalThis.events = [];
for (const type of ['progress', 'load', 'loadend']) {{
  xhr.upload.addEventListener(type, () => events.push(type));
}}
xhr.upload.addEventListener('loadend', () => Promise.resolve().then(() => {{
  xhr.timeout = {replacement};
  events.push('microtask');
}}));
xhr.ontimeout = () => events.push('timeout');
xhr.open('POST', '/held');
xhr.send('Test Message');
"#
        ))
        .expect("intercept upload without depending on network scheduling");
        let pending = vm.take_pending_subresource_fetch_infos();
        assert_eq!(pending.len(), 1);
        let internal_id = pending[0].internal_id;

        let context = vm.current_main_world().unwrap().context.clone();
        vm.renderer_document_isolate
            .with_entered_renderer_document_isolate(|isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = v8::Local::new(scope, &context);
                let scope = &mut v8::ContextScope::new(scope, context);
                let xhr = context
                    .global(scope)
                    .get(scope, v8str(scope, "xhr").into())
                    .unwrap();
                let xhr = v8::Local::<v8::Object>::try_from(xhr).unwrap();
                // Backdate only the request's native start timestamp. The public
                // setter must schedule a genuinely ready timer, without sleeping.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as f64;
                crate::network_host::set_xhr_state_number(
                    scope,
                    xhr,
                    crate::network_host::XHR_TIMEOUT_START_MS_SLOT,
                    now - 100.0,
                );
                let timeout = v8::Number::new(scope, 30.0);
                assert_eq!(
                    xhr.set(scope, v8str(scope, "timeout").into(), timeout.into()),
                    Some(true)
                );
                Ok(())
            })
            .expect("schedule expired timeout through the public setter");
        assert!(
            vm.has_ready_timeout(),
            "the old timeout must already be due"
        );

        let context = vm.current_main_world().unwrap().context.clone();
        vm.renderer_document_isolate
            .with_entered_renderer_document_isolate(|isolate| {
                let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = v8::Local::new(scope, &context);
                let scope = &mut v8::ContextScope::new(scope, context);
                let xhr = context
                    .global(scope)
                    .get(scope, v8str(scope, "xhr").into())
                    .unwrap();
                let xhr = v8::Local::<v8::Object>::try_from(xhr).unwrap();
                assert!(crate::network_host::apply_xhr_upload_event(
                    scope,
                    xhr,
                    internal_id,
                    moli_fetch::UploadEvent::Complete {
                        loaded: 12,
                        total: 12
                    },
                ));
                scope.perform_microtask_checkpoint();
                Ok(())
            })
            .expect("apply an admitted upload task and its microtask checkpoint");
        assert!(
            !vm.has_ready_timeout(),
            "the reaction must retire the ready timer"
        );
        assert_eq!(vm.ms_to_next_timeout().is_some(), replacement != 0);
        assert_eq!(
            vm.eval("JSON.stringify([xhr.timeout, xhr.readyState, events])")
                .unwrap(),
            format!(r#"[{replacement},1,["progress","load","loadend","microtask"]]"#),
        );
        vm.eval("xhr.abort()")
            .expect("retire the intercepted request");
    }
}
