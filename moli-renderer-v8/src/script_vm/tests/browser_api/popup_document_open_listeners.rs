use super::*;

#[tokio::test]
async fn popup_head_scripts_share_the_parser_write_position() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://popup-head-write.test/", &loader);
    vm.eval(
        r#"
globalThis.popupHeadWriteResult = null;
const html = `<!doctype html><head>
  <script>
    const script = document.currentScript;
    document.write('<p id="a">A</p>');
    Promise.resolve().then(() => Promise.resolve()).then(() => {
      document.open();
      document.write('<p id="job">job</p>');
      opener.popupHeadScriptKept = script !== null && document.currentScript === script;
    });
  <\/script>
  <script defer>
    document.writeln('<p id="b">B</p>');
    opener.popupHeadWriteResult = Array.from(document.querySelectorAll('p'), p => p.id).join(',');
  <\/script>
</head><body><p id="tail">T</p>`;
globalThis.popupHeadUrl = URL.createObjectURL(new Blob([html], {type:'text/html'}));
globalThis.popupHeadWindow = open(popupHeadUrl);
"#,
    )
    .expect("open a popup with two head scripts");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(popupHeadWriteResult !== null)",
        "true",
        "both head scripts have executed",
    )
    .await;
    let result = vm
        .eval("popupHeadWindow.close(); URL.revokeObjectURL(popupHeadUrl); JSON.stringify([popupHeadWriteResult, popupHeadScriptKept])")
        .expect("read the head script write order");
    assert_eq!(result, r#"["a,job,b,tail",true]"#);
}

#[tokio::test]
async fn popup_nonblocking_external_scripts_can_explicitly_open_document() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut request = String::new();
            reader.read_line(&mut request).await.unwrap();
            let mut header = String::new();
            loop {
                header.clear();
                if reader.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                    break;
                }
            }
            let path = request.split_whitespace().nth(1).unwrap();
            let (mime, body) = match path {
                "/defer.html" => (
                    "text/html",
                    r#"<!doctype html><p id="old">old</p><script defer src="/defer.js"></script>"#,
                ),
                "/async.html" => (
                    "text/html",
                    r#"<!doctype html><p id="old">old</p><script async src="/async.js"></script>"#,
                ),
                "/defer.js" | "/async.js" => (
                    "application/javascript",
                    r#"
document.write('<p id="ignored">ignored</p>');
const script = document.currentScript;
const kept = document.getElementById('old') !== null && document.getElementById('ignored') === null;
document.open();
const opened = document.getElementById('old') === null;
document.write('<p id="replacement">replacement</p>');
document.close();
const replacement = document.getElementById('replacement');
let hits = 0;
window.addEventListener('probe', () => ++hits);
Promise.resolve().then(() => Promise.resolve()).then(() => {
  document.write('');
  window.dispatchEvent(new Event('probe'));
  opener.popupExternalOpenResult = JSON.stringify([kept, opened, replacement !== null,
    document.getElementById('replacement') === replacement, hits, script !== null &&
    document.currentScript === script]);
});
"#,
                ),
                _ => panic!("unexpected popup request {request}"),
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &format!("http://{addr}/opener.html"),
        &loader,
    );
    let mut results = Vec::new();
    for mode in ["defer", "async"] {
        vm.eval(&format!(
            "globalThis.popupExternalOpenResult = null; globalThis.popupExternalWindow = open('http://{addr}/{mode}.html');"
        ))
        .expect("open a popup with an external script");
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(popupExternalOpenResult !== null)",
            "true",
            "popup external script reports document.open result",
        )
        .await;
        results.push(
            vm.eval(
                r#"
(() => {
  const popup = popupExternalWindow, d = popup.document;
  const result = JSON.parse(popupExternalOpenResult);
  d.write('<p id="later">later</p>');
  result.push(d.currentScript === null, d.getElementById('later') !== null &&
    d.getElementById('replacement') === null);
  d.close();
  popup.close();
  return JSON.stringify(result);
})()
"#,
            )
            .expect("read the popup external script result"),
        );
    }
    server.await.unwrap();
    assert_eq!(
        results,
        [
            "[true,true,true,true,1,true,true,true]",
            "[true,true,true,true,1,true,true,true]"
        ]
    );
}

#[tokio::test]
async fn popup_parser_write_keeps_existing_nodes_and_listeners() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_page_task_executor_test_vm_with_loader("https://popup-parser-write.test/", &loader);
    vm.eval(
        r#"
globalThis.popupWriteResult = null;
const html = `<!doctype html><body><button id="existing">before</button>
<script>
  const existing = document.getElementById('existing');
  const calls = [];
  window.addEventListener('probe', () => calls.push('window'));
  document.addEventListener('probe', () => calls.push('document'));
  existing.addEventListener('probe', () => calls.push('element'));
  window.addEventListener('load', () => calls.push('load'));
  document.write('');
  document.write('<p id="written">written</p>');
  document.writeln('<p id="next">next</p>');
  window.addEventListener('load', () => {
    for (const target of [window, document, existing]) {
      target.dispatchEvent(new Event('probe'));
    }
    opener.popupWriteResult = JSON.stringify({calls,
      kept: document.getElementById('existing') === existing,
      paragraphs: Array.from(document.querySelectorAll('p'), node => node.id)});
  });
<\/script><p id="tail">tail</p>`;
globalThis.popupWriteUrl = URL.createObjectURL(new Blob([html], {type:'text/html'}));
globalThis.popupWriteWindow = open(popupWriteUrl);
"#,
    )
    .expect("open a popup with parser-inserted writes");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(popupWriteResult !== null)",
        "true",
        "popup load after parser-inserted writes",
    )
    .await;
    let result = vm
        .eval("popupWriteWindow.close(); URL.revokeObjectURL(popupWriteUrl); popupWriteResult")
        .expect("read the popup load result");
    assert_eq!(
        result,
        r#"{"calls":["load","window","document","element"],"kept":true,"paragraphs":["written","next","tail"]}"#
    );
}

#[test]
fn popup_write_implicitly_opens_the_receiver_stream_once() {
    let mut vm = new_storage_test_vm("https://popup-implicit-write.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), d = w.document, calls = [];
  try {
    const old = d.body.appendChild(d.createElement('button'));
    w.addEventListener('probe', () => calls.push('old-window'));
    d.addEventListener('probe', () => calls.push('old-document'));
    old.addEventListener('probe', () => calls.push('old-element'));
    d.write('<p id="first">first</p>');
    const first = d.getElementById('first');
    w.addEventListener('probe', () => calls.push('new-window'));
    d.writeln('<p id="second">second</p>');
    for (const target of [w, d, old]) target.dispatchEvent(new Event('probe'));
    return JSON.stringify({calls, removed:!old.isConnected && d.querySelector('button') === null,
      kept:first !== null && d.getElementById('first') === first,
      text:d.body.textContent.trim()});
  } finally { w.close(); }
})()
"#,
        )
        .expect("only the first popup write should replace the stream");
    assert_eq!(
        result,
        r#"{"calls":["new-window"],"removed":true,"kept":true,"text":"firstsecond"}"#
    );
}

#[test]
fn popup_stream_methods_reject_an_element_receiver_without_erasing_listeners() {
    let mut vm = new_storage_test_vm("https://popup-stream-receiver.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), d = w.document;
  try {
    const button = d.body.appendChild(d.createElement('button'));
    let hits = 0;
    button.addEventListener('probe', () => ++hits);
    const errors = Array.from(['open', 'write', 'writeln', 'close'], name => {
      try { d[name].call(button); return null; }
      catch (error) { return error.name; }
    });
    button.dispatchEvent(new Event('probe'));
    return JSON.stringify({errors, hits});
  } finally { w.close(); }
})()
"#,
        )
        .expect("popup stream methods should reject an element receiver");
    assert_eq!(
        result,
        r#"{"errors":["TypeError","TypeError","TypeError","TypeError"],"hits":1}"#,
    );
}

#[test]
fn borrowed_popup_stream_methods_reject_xml_without_erasing_listeners() {
    let mut vm = new_storage_test_vm("https://popup-stream-receiver.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), xml = new DOMParser().parseFromString('<root/>', 'application/xml');
  try {
    const root = xml.documentElement;
    let hits = 0;
    for (const target of [xml, root]) target.addEventListener('probe', () => ++hits);
    const errors = Array.from(['open', 'write', 'writeln', 'close'], name => {
      try { w.document[name].call(xml); return null; }
      catch (error) { return error.name; }
    });
    for (const target of [xml, root]) target.dispatchEvent(new Event('probe'));
    return JSON.stringify({errors, hits, kept:xml.documentElement === root});
  } finally { w.close(); }
})()
"#,
        )
        .expect("borrowed methods should reject an XML Document");
    assert_eq!(
        result,
        r#"{"errors":["InvalidStateError","InvalidStateError","InvalidStateError","InvalidStateError"],"hits":2,"kept":true}"#,
    );
}

#[test]
fn borrowed_document_stream_methods_route_after_argument_conversion() {
    let mut vm = new_storage_test_vm("https://borrowed-document-stream.test/");
    vm.eval("document.write('<!doctype html><body>'); document.close();")
        .expect("initialize the opener document");
    let result = vm
        .eval(
            r#"
(() => {
  const popup = open(), frame = document.body.appendChild(document.createElement('iframe'));
  try {
    const d = popup.document, child = frame.contentDocument;
    const old = d.body.appendChild(d.createElement('p'));
    let hits = 0;
    popup.addEventListener('probe', () => ++hits);
    const error = new Error('conversion');
    const badMarkup = {toString() { throw error; }};
    const sameError = ['open', 'write'].every(name => {
      try { child[name].call(d, badMarkup); }
      catch (thrown) { return thrown === error; }
      return false;
    });
    popup.dispatchEvent(new Event('probe'));
    const kept = old.isConnected && hits === 1;

    child.write.call(d, {toString() {
      Document.prototype.open.call(d);
      Document.prototype.write.call(d, '<p id="first">first</p>');
      return '<p id="second">second</p>';
    }});
    child.close.call(d);
    popup.dispatchEvent(new Event('probe'));
    const popupWasReplaced = d.getElementById('first') !== null &&
      d.getElementById('second') !== null && !old.isConnected && hits === 1;

    d.open.call(child);
    d.write.call(child, '<p id="child">child</p>');
    d.close.call(child);
    return JSON.stringify([sameError, kept, popupWasReplaced,
      child.getElementById('child') !== null, d.getElementById('second') !== null]);
  } finally { popup.close(); frame.remove(); }
})()
"#,
        )
        .expect("borrowed methods should use the receiver's current stream");
    assert_eq!(result, "[true,true,true,true,true]");
}

#[test]
fn popup_document_open_removes_listeners_during_dispatch() {
    let mut vm = new_storage_test_vm("https://popup-open-during-dispatch.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), calls = [], controller = new AbortController();
  function victim() { calls.push('victim'); }
  try {
    w.addEventListener('probe', () => {
      calls.push('first');
      w.document.open();
      w.removeEventListener('probe', victim);
    });
    w.addEventListener('probe', victim, {signal:controller.signal});
    w.dispatchEvent(new Event('probe'));
    calls.push('next dispatch');
    w.addEventListener('probe', victim);
    controller.abort();
    w.dispatchEvent(new Event('probe'));
    return JSON.stringify(calls);
  } finally { w.close(); }
})()
"#,
        )
        .expect("popup open should remove active dispatch entries");
    assert_eq!(result, r#"["first","next dispatch","victim"]"#);
}

#[test]
fn popup_document_open_during_listener_options_keeps_new_registration() {
    let mut vm = new_storage_test_vm("https://popup-open-during-listener-options.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), calls = [];
  try {
    w.addEventListener('probe', () => calls.push('old'));
    w.addEventListener('probe', () => calls.push('new'), {
      get capture() { w.document.open(); return false; }
    });
    w.dispatchEvent(new Event('probe'));
    return JSON.stringify(calls);
  } finally { w.close(); }
})()
"#,
        )
        .expect("the options getter should clear the registered listeners");
    assert_eq!(result, r#"["new"]"#);
}

#[test]
fn popup_document_open_clears_shadow_tree_listeners_but_keeps_detached_nodes() {
    let mut vm = new_storage_test_vm("https://popup-document-open-listeners.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), d = w.document, calls = [];
  try {
    const host = d.body.appendChild(d.createElement('div'));
    const shadow = host.attachShadow({mode:'closed'});
    const nested = shadow.appendChild(d.createElement('div'));
    const inner = nested.attachShadow({mode:'open'});
    const leaf = inner.appendChild(d.createElement('span'));
    const detached = d.createElement('button');
    const template = d.body.appendChild(d.createElement('template'));
    const content = template.content.appendChild(d.createElement('button'));
    const nodes = [d, d.documentElement, d.head, d.body, host, shadow, nested, inner, leaf, template];
    for (let i = 0; i < nodes.length; ++i) {
      nodes[i].addEventListener('click', () => calls.push('tree' + i));
    }
    leaf.onclick = () => calls.push('old-handler');
    for (const [node, label] of [[detached, 'detached'], [content, 'template']]) {
      node.addEventListener('click', () => calls.push(label));
      node.onclick = () => calls.push(label + '-handler');
    }
    d.open();
    for (const node of [...nodes, detached, content]) node.dispatchEvent(new Event('click'));
    return JSON.stringify({calls:calls.sort(), leafHandler:leaf.onclick === null});
  } finally { w.close(); }
})()
"#,
        )
        .expect("popup document.open should erase only its shadow-including document tree");
    assert_eq!(
        result,
        r#"{"calls":["detached","detached-handler","template","template-handler"],"leafHandler":true}"#
    );
}

#[test]
fn popup_document_open_clears_its_window_without_clearing_other_windows() {
    let mut vm = new_storage_test_vm("https://popup-document-open-window-listeners.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), other = open(), d = w.document, calls = [];
  function root() { calls.push('opener'); }
  window.addEventListener('click', root);
  try {
    other.addEventListener('click', () => calls.push('other'));
    other.document.addEventListener('click', () => calls.push('other-document'));
    w.addEventListener('click', () => calls.push('old-window'));
    w.onclick = () => calls.push('old-handler');
    d.addEventListener('click', () => calls.push('old-document'));
    const body = d.body;
    body.onfocus = () => calls.push('old-focus');
    other.document.open.call(d);
    for (const target of [w, d, other, other.document, window]) {
      target.dispatchEvent(new Event('click'));
    }
    w.dispatchEvent(new Event('focus'));
    return JSON.stringify({calls, click:w.onclick === null,
      focus:w.onfocus === null, bodyFocus:body.onfocus === null});
  } finally { window.removeEventListener('click', root); w.close(); other.close(); }
})()
"#,
        )
        .expect("borrowed popup open should clear the receiver's Window only");
    assert_eq!(
        result,
        r#"{"calls":["other","other-document","opener"],"click":true,"focus":true,"bodyFocus":true}"#
    );
}

#[test]
fn popup_document_open_deactivates_content_handlers_and_bypasses_public_setters() {
    let mut vm = new_storage_test_vm("https://popup-document-open-content-handlers.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const w = open(), d = w.document, calls = [];
  try {
    const body = d.body;
    const compiled = body.appendChild(d.createElement('button'));
    const pending = body.appendChild(d.createElement('button'));
    const source = 'this.setAttribute("fired", "yes")';
    compiled.setAttribute('onclick', source);
    compiled.onclick = () => calls.push('old-compiled-handler');
    pending.setAttribute('onclick', source);
    const wasCompiled = typeof compiled.onclick === 'function';
    body.setAttribute('onfocus', 'window.retiredHandlerRan = true');
    d.onclick = () => calls.push('old-document');
    w.onclick = () => calls.push('old-window');
    let sets = 0;
    for (const target of [d, w]) {
      Object.defineProperty(target, 'onclick', {configurable:true, set() {
        ++sets;
        throw new Error('author setter');
      }});
    }
    d.open();
    for (const target of [compiled, pending, d, w]) target.dispatchEvent(new Event('click'));
    w.dispatchEvent(new Event('focus'));
    return JSON.stringify({calls, sets, wasCompiled,
      attributesKept:compiled.getAttribute('onclick') === source && pending.getAttribute('onclick') === source,
      handlersCleared:compiled.onclick === null && pending.onclick === null && w.onfocus === null,
      didNotRun:!compiled.hasAttribute('fired') && !pending.hasAttribute('fired') && w.retiredHandlerRan === undefined});
  } finally { w.close(); }
})()
"#,
        )
        .expect("popup open should erase native handlers without invoking page setters");
    assert_eq!(
        result,
        r#"{"calls":[],"sets":0,"wasCompiled":true,"attributesKept":true,"handlersCleared":true,"didNotRun":true}"#
    );
}
