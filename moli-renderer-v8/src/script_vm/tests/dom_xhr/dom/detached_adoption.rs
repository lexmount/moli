use super::*;

#[test]
fn foreign_import_and_adoption_errors_leave_the_shadow_tree_attached() {
    let mut vm = new_parsed_test_vm(
        "https://foreign-import-and-adoption-errors.test/base.html",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  const host = document.createElement('div');
  document.body.append(host);
  const root = host.attachShadow({mode: 'open'});
  const leaf = root.appendChild(document.createElement('span'));
  const errors = [];
  for (const method of ['importNode', 'adoptNode']) {
    try {
      child.document[method](root);
      return 'accepted ' + method;
    } catch (error) {
      if (!(error instanceof child.DOMException) || error instanceof DOMException) return 'realm';
      errors.push(error.name);
    }
    if (host.shadowRoot !== root || root.host !== host || leaf.parentNode !== root ||
        leaf.ownerDocument !== document || root.ownerDocument !== document) return 'detached';
  }
  return errors.join('|');
})()
"#,
        )
        .expect("distinguish shadow root import and adoption errors across realms");
    assert_eq!(result, "NotSupportedError|HierarchyRequestError");
}

#[test]
fn dom_parser_append_is_atomic_when_later_argument_is_invalid() {
    let mut vm = new_storage_test_vm("https://dom-parser-append-atomic.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<!doctype html><html><body></body></html>', 'text/html');
  try {
    doc.body.append('before', document);
  } catch (e) {
  }
  return [
    doc.body.childNodes.length,
    doc.body.textContent
  ].join('|');
})()
"#,
        )
        .expect("DOMParser append should not partially mutate on later invalid args");

    assert_eq!(result, "0|");
}

#[test]
fn detached_document_head_body_only_match_document_element_children() {
    let mut vm = new_storage_test_vm("https://detached-head-body-direct-children.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<!doctype html><html><head></head><body></body></html>', 'text/html');
  doc.removeChild(doc.documentElement);
  const html = doc.createElement('html');
  const body = doc.createElement('body');
  const section = doc.createElement('section');
  const nestedHead = doc.createElement('head');
  section.appendChild(nestedHead);
  body.appendChild(section);
  html.appendChild(body);
  doc.appendChild(html);
  return [
    doc.head === null,
    nestedHead.localName,
    doc.body.localName
  ].join('|');
})()
"#,
        )
        .expect("detached document head/body should only use direct html children");

    assert_eq!(result, "true|head|body");
}

#[test]
fn import_node_checks_the_node_before_reading_options() {
    let mut vm = new_parsed_test_vm(
        "https://import-node-checks-the-node.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const foreign = document.implementation.createHTMLDocument('');
  const real = foreign.body.appendChild(foreign.createElement('i'));
  let reads = 0;
  const options = {
    get selfOnly() { reads++; return false; },
    get customElementRegistry() { reads++; return undefined; }
  };
  for (const value of [Object.create(real), new Proxy(real, {}), {nodeType: 9}]) {
    try {
      document.importNode(value, options);
      return 'accepted';
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
    }
  }
  return [reads, real.parentNode === foreign.body, real.ownerDocument === foreign].join('|');
})()
"#,
        )
        .expect("validate importNode inputs before reading clone options");
    assert_eq!(result, "0|true|true");
}

#[test]
fn child_content_document_exposes_document_node_mutation_methods() {
    let mut vm = new_storage_test_vm("https://child-content-document-node-mutation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(iframe);
  const doc = iframe.contentDocument;
  const root = doc.documentElement;
  const before = [
    typeof doc.removeChild,
    typeof doc.appendChild,
    typeof doc.insertBefore,
    typeof doc.replaceChild,
    !!root
  ].join(',');

  const removed = doc.removeChild(root);
  const afterRemove = [
    removed === root,
    doc.documentElement === null,
    doc.body === null,
    root.parentNode === null,
    root.isConnected === false
  ].join(',');

  const replacement = root.cloneNode(true);
  doc.appendChild(replacement);
  const afterAppend = [
    doc.documentElement === replacement,
    doc.body === replacement.querySelector('body'),
    doc.lastChild === replacement,
    replacement.parentNode === doc,
    replacement.isConnected === true
  ].join(',');

  return `${before}|${afterRemove}|${afterAppend}`;
})()
"#,
        )
        .expect("child contentDocument should expose document node mutation methods");

    assert_eq!(
        result,
        "function,function,function,function,true|true,true,true,true,true|true,true,true,true,true"
    );
}

#[test]
fn child_window_exports_script_globals_even_when_script_throws() {
    let mut vm = new_storage_test_vm("https://child-script-throw-export.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(iframe);
  const win = iframe.contentWindow;
  const doc = iframe.contentDocument;
  doc.open();
  doc.write('<script>function keptFunction() { return this === window ? 7 : 0; } var keptVar = 3; throw new Error("boom");</script>');
  doc.close();
  return [
    typeof win.keptFunction,
    win.keptFunction(),
    win.keptVar
  ].join('|');
})()
"#,
        )
        .expect("child script globals should be exported before a runtime throw escapes");

    assert_eq!(result, "function|7|3");
}

#[test]
fn detached_dom_parser_nodes_keep_relationship_state_after_node_prototype_migration() {
    let mut vm = new_storage_test_vm("https://detached-dom-node-prototype-shadowing.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body><p id="a"></p><span id="b"></span></body></html>',
    'text/html'
  );
  const body = doc.body;
  const a = doc.getElementById('a');
  const b = doc.getElementById('b');
  const div = doc.createElement('div');

  const before = [
    Object.prototype.hasOwnProperty.call(body, 'childNodes'),
    Object.prototype.hasOwnProperty.call(body, 'firstChild'),
    Object.prototype.hasOwnProperty.call(body, 'lastChild'),
    Object.prototype.hasOwnProperty.call(a, 'parentNode'),
    Object.prototype.hasOwnProperty.call(a, 'nextSibling'),
    Object.prototype.hasOwnProperty.call(b, 'previousSibling'),
    Object.prototype.toString.call(body.childNodes),
    Array.from(body.childNodes).map(node => node.id).join(','),
    Object.prototype.toString.call(div.childNodes),
    Array.from(div.childNodes).length,
    body.firstChild === a,
    body.lastChild === b,
    a.parentNode === body,
    a.nextSibling === b,
    b.previousSibling === a
  ].join('|');

  body.insertBefore(div, b);
  const text = doc.createTextNode('x');
  div.appendChild(text);

  const after = [
    Array.from(body.childNodes).map(node => node.id || node.nodeName).join(','),
    body.firstChild === a,
    body.lastChild === b,
    div.parentNode === body,
    Object.prototype.toString.call(div.childNodes),
    Array.from(div.childNodes).length,
    div.firstChild === text,
    div.lastChild === text,
    text.parentNode === div
  ].join('|');

  return `${before}||${after}`;
})()
"#,
        )
        .expect("detached DOMParser nodes should retain own relationship state");

    assert_eq!(
        result,
        "false|false|false|false|false|false|[object NodeList]|a,b|[object NodeList]|0|true|true|true|true|true||a,DIV,b|true|true|true|[object NodeList]|1|true|true|true"
    );
}

#[test]
fn detached_document_moves_deep_live_subtree_without_snapshot_recursion() {
    run_large_stack_dom_test("detached-adopt-depth", || {
        let mut vm = new_storage_test_vm("https://detached-adopt-depth.test/");

        let result = vm
            .eval(
                r#"
(() => {
  const detached = document.implementation.createDocument(null, 'container', null);
  const root = document.createElement('div');
  const nodes = [root];
  let cursor = root;
  for (let i = 0; i < 514; i++) {
    const child = document.createElement('div');
    cursor.appendChild(child);
    nodes.push(child);
    cursor = child;
  }
  try {
    const returned = detached.documentElement.appendChild(root);
    return [
      returned === root,
      detached.documentElement.childNodes.length === 1,
      nodes.length === 515,
      nodes.every((node, i) => node.ownerDocument === detached &&
        node.parentNode === (i ? nodes[i - 1] : detached.documentElement) &&
        node.firstChild === (nodes[i + 1] || null))
    ].join('|');
  } catch (error) {
    return `${error.name}:${detached.documentElement.childNodes.length}`;
  }
})()
"#,
            )
            .expect("deep native subtree adoption should preserve identity without a JS snapshot");

        assert_eq!(result, "true|true|true|true");
    });
}

#[test]
fn adoption_keeps_wrapped_descendants_and_attributes_alive() {
    let mut vm = new_parsed_test_vm("https://dom.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.implementation.createHTMLDocument('');
  const host = source.body.appendChild(source.createElement('main'));
  host.innerHTML = '<i title="kept">value</i>';
  const child = host.firstChild;
  const attr = child.getAttributeNode('title');
  const adopted = document.adoptNode(host);
  return [adopted === host, adopted.firstChild === child, child.ownerDocument === document,
          child.getAttributeNode('title') === attr, attr.ownerDocument === document].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true|true|true");
}

#[test]
fn adopted_custom_elements_keep_their_original_definition() {
    let mut vm = new_parsed_test_vm("https://custom-elements.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const calls = [];
  class Local extends HTMLElement {
    adoptedCallback(from, to) { calls.push(from === document && to === child.document); }
  }
  customElements.define('x-moving', Local);
  const source = document.createElement('x-moving');
  const moved = child.document.adoptNode(source);
  return [moved === source, moved instanceof Local, calls[0], calls.length].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true|1");
}
