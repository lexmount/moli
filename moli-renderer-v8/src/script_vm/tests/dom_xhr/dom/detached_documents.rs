use super::*;

#[test]
fn attribute_name_conversion_follows_adoption_without_repeating_user_code() {
    let mut vm = new_storage_html_test_vm("https://attribute-lookup.test/");
    vm.eval(
        r#"
      (() => {
        const frame = document.body.appendChild(document.createElement('iframe'));
        const other = frame.contentDocument;
        const el = document.body.appendChild(document.createElement('div'));
        let calls = 0;
        const adopt = (doc, key) => ({
          toString() {
            calls++;
            doc.adoptNode(el);
            doc.body.appendChild(el);
            el.setAttribute('data-label', 'value' + calls);
            el.setAttributeNS('urn:item', 'item:id', 'item' + calls);
            return key;
          }
        });
        if (el.getAttribute(adopt(other, 'data-label')) !== 'value1') throw Error('get');
        if (el.getAttributeNS('urn:item', adopt(document, 'id')) !== 'item2') throw Error('getNS');
        if (!el.hasAttribute(adopt(other, 'data-label'))) throw Error('has');
        if (!el.hasAttributeNS(adopt(document, 'urn:item'), 'id')) throw Error('hasNS');
        if (calls !== 4 || el.ownerDocument !== document) throw Error('conversion count');
        const marker = {};
        try { el.getAttribute({toString() { throw marker; }}); }
        catch (error) { if (error === marker) return; }
        throw Error('lost conversion exception');
      })()
    "#,
    )
    .unwrap();
}

#[test]
fn detached_document_write_continues_inside_adopted_open_elements() {
    let mut vm = new_storage_html_test_vm("https://detached-document-write.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.implementation.createHTMLDocument();
  const mount = document.body.appendChild(document.createElement('main'));
  source.write('<!doctype html><div id="panel"><section id="slot">');
  const panel = source.body.firstElementChild;
  mount.appendChild(panel);

  source.write('<str');
  source.write('ong id="answer">Streamed answer</strong></section></div>');
  source.writeln('<p id="following">Following</p>');
  source.close();

  const answer = document.getElementById('answer');
  return JSON.stringify([
    mount.firstElementChild === panel,
    answer?.parentElement.id,
    answer?.ownerDocument === document,
    answer?.textContent,
    source.body.firstElementChild.id,
  ]);
})()
"#,
        )
        .expect("detached document writes should retain the open element stack");
    assert_eq!(
        result,
        r#"[true,"slot",true,"Streamed answer","following"]"#
    );
}

#[test]
fn detached_document_write_open_resets_the_stream_and_scripts_remain_inert() {
    let mut vm = new_storage_html_test_vm("https://detached-document-write-open.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.implementation.createHTMLDocument('Original');
  const originalBody = source.body;
  const initialState = source.readyState;
  source.write('<title>Streamed</title><p id="old">Old');
  const title = source.title;
  const firstBody = source.body;
  source.open();
  const openState = source.readyState;
  source.write('<p id="new">New</p><script>window.detachedScriptRan = true</script>');
  source.close();
  const script = source.body.lastElementChild;
  document.body.appendChild(script);
  return JSON.stringify([
    [initialState, openState, source.readyState],
    title,
    firstBody !== originalBody,
    source.body !== firstBody,
    source.body.firstElementChild.id,
    source.getElementById('old') === null,
    !window.detachedScriptRan,
  ]);
})()
"#,
        )
        .expect("a detached document can replace its write stream");
    assert_eq!(
        result,
        r#"[["complete","loading","complete"],"Streamed",true,true,"new",true,true]"#
    );
}

#[test]
fn detached_document_write_preserves_window_event_handlers() {
    let mut vm = new_storage_html_test_vm("https://detached-document-window-handlers.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const loadHandler = () => {};
  const errorHandler = () => {};
  window.onload = loadHandler;
  window.onerror = errorHandler;

  return JSON.stringify(['body', 'frameset'].map(tag => {
    const source = document.implementation.createHTMLDocument();
    source.write(`<!doctype html><${tag} onload="void 0" onerror="void 0">`);
    source.close();
    const element = source.querySelector(tag);
    return [
      element?.getAttribute('onload'),
      element?.getAttribute('onerror'),
      window.onload === loadHandler,
      window.onerror === errorHandler,
    ];
  }));
})()
"#,
        )
        .expect("detached writes should keep Window handlers on the active document");
    assert_eq!(
        result,
        r#"[["void 0","void 0",true,true],["void 0","void 0",true,true]]"#
    );
}

#[test]
fn detached_document_write_updates_only_the_adopting_iframe_window() {
    let mut vm = new_storage_html_test_vm("https://detached-write-iframe-handlers.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.body.appendChild(document.createElement('iframe'));
  const child = frame.contentWindow;
  const childDoc = frame.contentDocument;
  const source = document.implementation.createHTMLDocument();
  source.write('<!doctype html><html><head></head>');
  const root = childDoc.adoptNode(source.documentElement);
  childDoc.replaceChild(root, childDoc.documentElement);

  const parentLoad = () => {};
  const parentError = () => {};
  const childLoad = () => {};
  const childError = () => {};
  window.onload = parentLoad;
  window.onerror = parentError;
  child.onload = childLoad;
  child.onerror = childError;
  const childHandlersInstalled = child.onload === childLoad && child.onerror === childError;

  source.write('<body onload="void 0" onerror="void 0">');
  return JSON.stringify({
    inChildDocument: root.querySelector('body')?.ownerDocument === childDoc,
    childHandlersInstalled,
    parentHandlersPreserved: [window.onload === parentLoad, window.onerror === parentError],
    childHandlersReplaced: [child.onload !== childLoad, child.onerror !== childError],
  });
})()
"#,
        )
        .expect("writing into the adopted iframe root should evaluate");
    assert_eq!(
        result,
        r#"{"inChildDocument":true,"childHandlersInstalled":true,"parentHandlersPreserved":[true,true],"childHandlersReplaced":[true,true]}"#
    );
}

#[test]
fn invalid_root_replacement_leaves_a_foreign_fragment_available_for_retry() {
    let mut vm = new_parsed_test_vm(
        "https://document-fragment-replacement-retry.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createDocument(null, 'old');
  const old = doc.documentElement;
  const fragment = document.createDocumentFragment();
  fragment.append(document.createElement('b'), document.createElement('i'));
  let failure;
  try { doc.replaceChild(fragment, old); }
  catch (error) { failure = error.name; }
  const before = [
    failure, doc.documentElement === old, fragment.childNodes.length,
    fragment.firstChild.ownerDocument === document,
  ];
  fragment.lastChild.remove();
  const replaced = doc.replaceChild(fragment, old);
  return [...before, replaced === old, doc.documentElement.localName,
          fragment.childNodes.length, doc.documentElement.ownerDocument === doc].join('|');
})()
"#,
        )
        .expect("retry a rejected document root replacement with the same fragment");
    assert_eq!(result, "HierarchyRequestError|true|2|true|true|b|0|true");
}

#[test]
fn detached_document_write_open_resets_quirks_before_a_complete_doctype() {
    let mut vm = new_storage_html_test_vm("https://detached-document-write-quirks.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.implementation.createHTMLDocument();
  source.write('<p>Old');
  source.close();
  const beforeOpen = source.compatMode;

  source.open();
  const afterOpen = source.compatMode;
  source.write('<!doctype html');
  const duringDoctype = source.compatMode;
  source.write('><p class="Example">New</p>');
  source.close();
  return JSON.stringify([
    beforeOpen,
    afterOpen,
    duringDoctype,
    source.compatMode,
    source.doctype?.name,
    source.querySelector('.example') === null,
    source.querySelector('.Example')?.textContent,
  ]);
})()
"#,
        )
        .expect("opening a detached document should reset quirks mode immediately");
    assert_eq!(
        result,
        r#"["BackCompat","CSS1Compat","CSS1Compat","CSS1Compat","html",true,"New"]"#
    );
}

#[test]
fn detached_document_tag_collection_exposes_named_item() {
    let mut vm = new_storage_test_vm("https://detached-document-named-item.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><head><meta name="greyEnv" content="prod"><meta id="by-id" content="id"></head></html>',
    'text/html'
  );
  const metas = doc.getElementsByTagName('meta');
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return 'throw:' + error.name;
    }
  };
  return [
    Object.prototype.toString.call(metas),
    typeof metas.namedItem,
    Object.hasOwn(metas, 'length'),
    Object.hasOwn(metas, 'item'),
    Object.hasOwn(metas, 'namedItem'),
    Object.hasOwn(metas, Symbol.iterator),
    Object.getOwnPropertyDescriptor(HTMLCollection.prototype, 'length').get.call(metas),
    metas.namedItem({ toString() { return 'greyEnv'; } }) && metas.namedItem('greyEnv').getAttribute('content'),
    metas.namedItem('by-id') && metas.namedItem('by-id').getAttribute('content'),
    metas.namedItem('missing') === null,
    probe(() => metas.namedItem(undefined)),
    probe(() => metas.namedItem()),
    probe(() => metas.namedItem(Symbol('name')))
  ].join('|');
})()
"#,
        )
        .expect("detached document tag collection namedItem should be available");

    assert_eq!(
        result,
        "[object HTMLCollection]|function|false|false|false|false|2|prod|id|true|null|throw:TypeError|throw:TypeError"
    );
}

#[test]
fn detached_document_insert_updates_collection_and_sibling_surface() {
    let mut vm = new_storage_test_vm("https://detached-dom-surface-sync.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body><p id="a" name="alpha"></p><span id="b"></span></body></html>',
    'text/html'
  );
  const inserted = doc.createElement('section');
  inserted.id = 'mid';
  inserted.setAttribute('name', 'middle');
  doc.body.insertBefore(inserted, doc.getElementById('b'));
  const children = doc.body.children;
  return [
    Object.prototype.toString.call(children),
    children.length,
    children.item(0) === doc.getElementById('a'),
    children.item(1) === inserted,
    children.item(99) === null,
    children.namedItem('middle') === inserted,
    children.namedItem('mid') === inserted,
    inserted.previousSibling.id,
    inserted.nextSibling.id,
    doc.body.firstChild.id,
    doc.body.lastChild.id,
    doc.body.childNodes.length
  ].join('|');
})()
"#,
        )
        .expect("detached DOM insertion should refresh collection and sibling surface");

    assert_eq!(
        result,
        "[object HTMLCollection]|3|true|true|true|true|true|a|b|a|b|3"
    );
}

#[test]
fn detached_document_node_mutation_methods_refresh_document_surface() {
    let mut vm = new_storage_test_vm("https://detached-document-node-mutation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<!doctype html><html><head><title>x</title></head><body><p id="a"></p></body></html>',
    'text/html'
  );
  const before = [
    typeof doc.removeChild,
    typeof doc.appendChild,
    typeof doc.insertBefore,
    typeof doc.replaceChild,
    doc.doctype && doc.doctype.nodeType,
    doc.documentElement && doc.documentElement.nodeName,
    doc.body && doc.body.nodeName
  ].join(',');

  const originalRoot = doc.documentElement;
  const doctype = doc.doctype;
  const removed = doc.removeChild(originalRoot);
  const afterRemove = [
    removed === originalRoot,
    doc.documentElement === null,
    doc.body === null,
    doc.firstChild === doctype,
    doc.lastChild === doctype,
    originalRoot.parentNode === null,
    originalRoot.isConnected === false
  ].join(',');

  const replacement = originalRoot.cloneNode(true);
  doc.appendChild(replacement);
  const afterAppend = [
    doc.documentElement === replacement,
    doc.body === replacement.querySelector('body'),
    doc.head === replacement.querySelector('head'),
    doc.firstChild === doctype,
    doc.lastChild === replacement,
    replacement.parentNode === doc,
    replacement.isConnected === true,
    doc.childNodes.length
  ].join(',');

  const html2 = doc.createElement('html');
  doc.replaceChild(html2, replacement);
  const afterReplace = [
    doc.documentElement === html2,
    doc.lastChild === html2,
    replacement.parentNode === null,
    html2.parentNode === doc
  ].join(',');

  return `${before}|${afterRemove}|${afterAppend}|${afterReplace}`;
})()
"#,
        )
        .expect("detached document node mutation methods should refresh document surface");

    assert_eq!(
        result,
        "function,function,function,function,10,HTML,BODY|true,true,true,true,true,true,true|true,true,true,true,true,true,true,2|true,true,true,true"
    );
}

#[test]
fn detached_document_can_append_dom_parser_snapshot_clone() {
    let mut vm = new_storage_test_vm("https://detached-document-dom-parser-clone.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const referenceDoc = document.implementation.createHTMLDocument("");
  referenceDoc.removeChild(referenceDoc.documentElement);
  const snapshot = new DOMParser().parseFromString(
    '<!doctype html><html><head><title>x</title></head><body><p id="a"></p></body></html>',
    'text/html'
  );
  const snapshotClone = snapshot.documentElement.cloneNode(true);
  referenceDoc.appendChild(snapshotClone);
  const childDoc = new DOMParser().parseFromString(
    '<!doctype html><html><head></head><body></body></html>',
    'text/html'
  );
  childDoc.removeChild(childDoc.documentElement);
  const referenceClone = referenceDoc.documentElement.cloneNode(true);
  const appendedToChild = childDoc.appendChild(referenceClone);
  return [
    referenceDoc.documentElement && referenceDoc.documentElement.nodeName,
    referenceDoc.body && referenceDoc.body.nodeName,
    referenceDoc.getElementById('a') && referenceDoc.getElementById('a').nodeName,
    referenceDoc.documentElement === snapshotClone,
    snapshotClone.parentNode === null,
    snapshot.documentElement.parentNode === snapshot,
    referenceClone.nodeType,
    referenceClone.nodeName,
    referenceClone.localName,
    referenceClone.namespaceURI,
    referenceClone.childNodes && referenceClone.childNodes.length,
    typeof referenceClone.getAttributeNames,
    appendedToChild && appendedToChild.nodeType,
    appendedToChild && appendedToChild.__lmDomParserId === undefined,
    childDoc.documentElement && childDoc.documentElement.nodeName,
    childDoc.body && childDoc.body.nodeName,
    childDoc.getElementById('a') && childDoc.getElementById('a').nodeName,
    childDoc.documentElement === appendedToChild,
    referenceClone.parentNode === childDoc,
    referenceDoc.documentElement.parentNode === referenceDoc
  ].join('|');
})()
"#,
        )
        .expect("detached document should import DOMParser snapshot clones");

    assert_eq!(
        result,
        "HTML|BODY|P|true|false|true|1|HTML|html|http://www.w3.org/1999/xhtml|2|function|1|true|HTML|BODY|P|true|true|true"
    );
}

#[test]
fn dom_parser_uses_the_constructor_windows_document_url() {
    let mut vm = new_storage_html_test_vm("https://parser-realm.test/parent");
    let result = vm.eval(r#"(() => {
        const frame = document.body.appendChild(document.createElement("iframe"));
        const child = frame.contentWindow;
        const childURL = child.document.URL;
        if (childURL === document.URL) return "setup";
        const parse = DOMParser.prototype.parseFromString;
        const other = child.DOMParser.prototype.parseFromString;
        const fromChild = Reflect.construct(child.DOMParser, [], DOMParser);
        const fromParent = Reflect.construct(DOMParser, [], child.DOMParser);
        for (const mime of ["text/html", "application/xml"]) {
            const doc = parse.call(fromChild, "<root/>", mime);
            if (doc.URL !== childURL || doc.documentURI !== childURL) return "child " + mime;
            if (other.call(fromParent, "<root/>", mime).URL !== document.URL) return "parent " + mime;
        }
        frame.remove();
        return parse.call(fromChild, "<p>", "text/html").URL === childURL ? "ok" : "retained";
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dom_parser_import_uses_native_children_after_child_nodes_tamper() {
    let mut vm = new_storage_test_vm("https://dom-parser-import-native-children.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = new DOMParser().parseFromString(
    '<!doctype html><html><body><section id="source"><span id="real">ok</span></section></body></html>',
    'text/html'
  );
  const section = source.getElementById('source');
  const real = source.getElementById('real');
  const fake = source.createElement('fake-node');
  fake.id = 'fake';
  const projected = section.childNodes;
  projected[0] = fake;
  projected.length = 1;
  source.__lmDomParserId = 999999;
  source.__lmDomParserNode = 999999;
  section.__lmDomParserId = 999999;
  section.__lmDomParserNode = 999999;
  real.__lmDomParserId = 999999;
  real.__lmDomParserNode = 999999;
  const realAfterTamper = source.getElementById('real');

  const target = new DOMParser().parseFromString(
    '<!doctype html><html><head></head><body></body></html>',
    'text/html'
  );
  const imported = target.body.appendChild(section);
  return [
    imported.nodeName,
    imported.ownerDocument === target,
    imported.childNodes.length,
    imported.firstChild && imported.firstChild.nodeName,
    imported.firstChild && imported.firstChild.id,
    imported.textContent,
    target.getElementById('real') === imported.firstChild,
    realAfterTamper === real,
    realAfterTamper.parentNode === section,
    target.getElementById('fake') === null,
    fake.parentNode === null
  ].join('|');
})()
"#,
        )
        .expect("DOMParser import should use native source children after childNodes tamper");

    assert_eq!(
        result,
        "SECTION|true|1|SPAN|real|ok|true|true|true|true|true"
    );
}

#[test]
fn dom_parser_native_query_selector_all_declares_node_list_shell() {
    let mut vm = new_storage_test_vm("https://dom-parser-native-node-list-shell.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = new DOMParser().parseFromString(
    '<!doctype html><html><body><section id="root"><span id="a"></span><span id="b"></span></section></body></html>',
    'text/html'
  );
  const root = source.getElementById('root');
  const list = root.querySelectorAll('span');
  const methodShape = (prototype, key) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, key);
    return [
      !!descriptor,
      descriptor && descriptor.enumerable,
      descriptor && descriptor.configurable,
      descriptor && descriptor.writable,
      descriptor && typeof descriptor.value,
      descriptor && descriptor.value.name,
      descriptor && descriptor.value.length
    ].join(':');
  };
  const beforeDataName = Object.getOwnPropertyNames(list).includes('data');
  list.data = { items: [] };
  return [
    Object.prototype.toString.call(list),
    list.constructor && list.constructor.name,
    Object.getPrototypeOf(list) === NodeList.prototype,
    list.length,
    list[0].id,
    list[1].id,
    list[2] === undefined,
    list.item(0).id,
    list.item(1).id,
    list.item(2) === null,
    Array.from(list).map(node => node.id).join(','),
    Object.hasOwn(list, 'length'),
    Object.hasOwn(list, 'item'),
    Object.hasOwn(list, Symbol.iterator),
    methodShape(NodeList.prototype, 'item'),
    methodShape(NodeList.prototype, Symbol.iterator).split(':').slice(0, 5).join(':'),
    NodeList.prototype[Symbol.iterator] === Array.prototype.values,
    beforeDataName,
    Object.prototype.hasOwnProperty.call(list, 'data'),
    list.item(0).id,
    Array.from(list).map(node => node.id).join(',')
  ].join('|');
})()
"#,
        )
        .expect("DOMParser native NodeList shell should be declared");

    assert_eq!(
        result,
        "[object NodeList]|NodeList|true|2|a|b|true|a|b|true|a,b|false|false|false|true:true:true:true:function:item:1|true:false:true:true:function|true|false|true|a|a,b"
    );
}

#[test]
fn dom_parser_preserves_element_properties_on_both_sides_of_the_eager_limit() {
    let mut vm = new_storage_html_test_vm("https://dom-parser-element-properties.test/");
    let result = vm.eval(r#"
(() => {
  // The parser inserts document, html, head and body before these four nodes.
  for (const count of [0, 992, 993, 1500]) {
    const d = new DOMParser().parseFromString(
      "<section></section><select><option>x</option></select>" + "<br>".repeat(count),
      "text/html"
    );
    const element = d.querySelector("section");
    const symbol = Symbol("extra");
    for (const name of ["href", "src", "name", "customValue", symbol]) {
      const value = {};
      if (!Reflect.set(element, name, value) || element[name] !== value ||
          !Object.hasOwn(element, name) || !(name in element)) throw Error("write " + count);
    }
    const method = () => "override";
    element.querySelector = method;
    if (element.querySelector !== method || d.body.firstElementChild !== element) throw Error("identity");
    document.body.appendChild(element);
    if (element[symbol] === undefined || element.querySelector !== method) throw Error("adoption");
    delete element.querySelector;
    if (element.querySelector !== Element.prototype.querySelector) throw Error("prototype");
  }
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dom_parser_import_and_adoption_preserve_native_attributes_after_method_tamper() {
    let mut vm = new_storage_test_vm("https://dom-parser-import-native-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = new DOMParser().parseFromString(
    '<!doctype html><html><body><section id="source" data-real="native"></section></body></html>',
    'text/html'
  );
  const section = source.getElementById('source');
  section.setAttributeNS('urn:attr', 'a:flag', 'value');
  section.getAttributeNames = () => ['data-fake'];
  section.getAttribute = () => 'tampered';

  const target = new DOMParser().parseFromString(
    '<!doctype html><html><head></head><body></body></html>',
    'text/html'
  );
  const imported = target.importNode(section, true);
  const adopted = target.body.appendChild(section);
  // Moving a node preserves its object and own properties. Use the IDL
  // methods to check native attributes on both the copy and the original.
  const inspect = node => [
    Element.prototype.getAttribute.call(node, 'id'),
    Element.prototype.getAttribute.call(node, 'data-real'),
    Element.prototype.getAttribute.call(node, 'data-fake'),
    node.getAttributeNS('urn:attr', 'flag'),
    node.hasAttributeNS('urn:attr', 'flag'),
    Element.prototype.getAttributeNames.call(node).join(',')
  ].join('|');
  return [
    imported !== section && imported.ownerDocument === target,
    !Object.hasOwn(imported, 'getAttribute') && !Object.hasOwn(imported, 'getAttributeNames'),
    adopted === section && target.body.firstChild === section && adopted.ownerDocument === target,
    adopted.getAttribute('id'),
    adopted.getAttributeNames().join(','),
    inspect(imported), inspect(adopted)
  ].join('|');
})()
"#,
        )
        .expect("DOMParser import should use native source attributes after method tamper");

    let attrs = "source|native||value|true|id,data-real,a:flag";
    assert_eq!(
        result,
        format!("true|true|true|tampered|data-fake|{attrs}|{attrs}")
    );
}

#[test]
fn parent_node_prepend_can_reuse_the_existing_first_child() {
    let mut vm = new_storage_test_vm("https://parent-node-prepend-existing-first.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement('div');
  const first = document.createElement('span');
  const second = document.createElement('em');
  first.id = 'first';
  second.id = 'second';
  host.append(first, second);
  (document.body || document.documentElement || document).appendChild(host);

  const firstResult = host.prepend(first);
  const afterFirst = Array.from(host.children, child => child.id).join(',');
  const secondResult = host.prepend(second);
  const afterSecond = Array.from(host.children, child => child.id).join(',');
  host.prepend(second);

  return [
    firstResult === undefined,
    afterFirst,
    secondResult === undefined,
    afterSecond,
    Array.from(host.children, child => child.id).join(',')
  ].join('|');
})()
"#,
        )
        .expect("ParentNode.prepend should move an existing reference child");

    assert_eq!(result, "true|first,second|true|second,first|second,first");
}

#[test]
fn detached_document_parent_node_append_and_prepend_match_child_fixture_needs() {
    let mut vm = new_storage_test_vm("https://detached-document-parent-node-append.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<!doctype html><html><head></head><body><p id="host"></p></body></html>',
    'text/html'
  );
  const host = doc.getElementById('host');
  const child = doc.createElement('span');
  child.id = 'local';
  child.setAttribute('data-kind', 'fixture');
  const textHost = doc.createElement('p');
  textHost.textContent = 'seed';
  host.append(child, 'tail');
  host.prepend('head');

  const foreignDoc = document.implementation.createHTMLDocument('');
  const foreign = foreignDoc.createElement('em');
  foreign.id = 'foreign';
  foreign.append('copy');
  host.append(foreign);

  return [
    typeof host.append,
    typeof host.prepend,
    host.childNodes.length,
    host.firstChild.nodeValue,
    host.childNodes[1] === child,
    host.childNodes[2].nodeValue,
    host.lastChild.nodeName,
    host.lastChild.id,
    host.lastChild.textContent,
    foreign.parentNode === null,
    doc.getElementById('foreign') === host.lastChild,
    textHost.firstChild && textHost.firstChild.nodeValue,
    textHost.childNodes.length,
    child.attributes.length,
    child.attributes[0] && child.attributes[0].name,
    child.attributes[0] && child.attributes[0].value,
    child.attributes['data-kind'] && child.attributes['data-kind'].value,
    Object.prototype.toString.call(child.attributes)
  ].join('|');
})()
"#,
        )
        .expect("detached document append/prepend should support strings and foreign clones");

    assert_eq!(
        result,
        "function|function|4|head|true|tail|EM|foreign|copy|false|true|seed|1|2|id|local|fixture|[object NamedNodeMap]"
    );
}

#[test]
fn child_content_document_element_attributes_are_indexed() {
    let mut vm = new_storage_test_vm("https://child-content-document-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(iframe);
  const doc = iframe.contentDocument;
  const node = doc.createElement('p');
  node.id = 'child';
  node.setAttribute('data-kind', 'fixture');
  const referenceDoc = document.implementation.createHTMLDocument('');
  referenceDoc.removeChild(referenceDoc.documentElement);
  doc.body.setAttribute('onload', 'run()');
  const sourceClone = doc.documentElement.cloneNode(true);
  const sourceCloneBody = sourceClone.querySelector('body');
  const sourceCloneBodyAttributes = [
    sourceCloneBody.attributes.length,
    sourceCloneBody.attributes[0] && sourceCloneBody.attributes[0].name,
    sourceCloneBody.attributes[0] && sourceCloneBody.attributes[0].value,
    sourceCloneBody.attributes.item(0) && sourceCloneBody.attributes.item(0).name,
    sourceCloneBody.attributes.getNamedItem('onload') && sourceCloneBody.attributes.getNamedItem('onload').value
  ].join(',');
  referenceDoc.appendChild(sourceClone);
  doc.removeChild(doc.documentElement);
  doc.appendChild(referenceDoc.documentElement.cloneNode(true));
  const restored = doc.createElement('p');
  restored.id = 'restored';
  restored.setAttribute('data-kind', 'clone-path');
  return [
    node.attributes.length,
    node.attributes[0] && node.attributes[0].name,
    node.attributes[0] && node.attributes[0].value,
    node.attributes['data-kind'] && node.attributes['data-kind'].value,
    Object.prototype.toString.call(node.attributes),
    restored.attributes.length,
    restored.attributes[0] && restored.attributes[0].name,
    restored.attributes[0] && restored.attributes[0].value,
    restored.attributes['data-kind'] && restored.attributes['data-kind'].value,
    doc.body.attributes.length,
    doc.body.attributes[0] && doc.body.attributes[0].name,
    doc.body.attributes[0] && doc.body.attributes[0].value,
    sourceCloneBodyAttributes
  ].join('|');
})()
"#,
        )
        .expect("child contentDocument element attributes should be indexed");

    assert_eq!(
        result,
        "2|id|child|fixture|[object NamedNodeMap]|2|id|restored|clone-path|1|onload|run()|1,onload,run(),onload,run()"
    );
}

#[test]
fn detached_html_document_created_elements_persist_direct_attributes() {
    let mut vm = new_storage_test_vm("https://detached-create-html-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('');
  const p = doc.createElement('p');
  p.setAttribute('data-kind', 'local');
  p.id = 'host';
  doc.body.setAttribute('onload', 'run()');
  const a = doc.createElement('a');
  a.href = 'http://example.org/?ä';
  const svg = doc.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', '0 0 10 10');
  return [
    p.getAttribute('data-kind'),
    p.hasAttribute('data-kind'),
    p.attributes.length,
    p.attributes[0] && p.attributes[0].name,
    p.attributes[0] && p.attributes[0].value,
    p.attributes.getNamedItem('data-kind') && p.attributes.getNamedItem('data-kind').value,
    p.id,
    p.getAttribute('id'),
    doc.body.getAttribute('onload'),
    doc.body.attributes[0] && doc.body.attributes[0].name,
    a.getAttribute('href'),
    a.href,
    svg.getAttribute('viewBox'),
    svg.getAttribute('viewbox')
  ].join('|');
})()
"#,
        )
        .expect("detached createHTMLDocument elements should persist direct attributes");

    assert_eq!(
        result,
        "local|true|2|data-kind|local|local|host|host|run()|onload|http://example.org/?ä|http://example.org/?%C3%A4|0 0 10 10|"
    );
}

#[test]
fn constructed_document_xhtml_anchor_reflects_url_href() {
    let mut vm = new_storage_test_vm("https://constructed-document-anchor.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new Document();
  const a = doc.createElementNS('http://www.w3.org/1999/xhtml', 'a');
  a.href = 'http://example.org/?ä';
  return [
    a.constructor === HTMLAnchorElement,
    a instanceof HTMLAnchorElement,
    a.getAttribute('href'),
    a.href
  ].join('|');
})()
"#,
        )
        .expect("constructed Document XHTML anchors should reflect URL href");

    assert_eq!(
        result,
        "true|true|http://example.org/?ä|http://example.org/?%C3%A4"
    );
}

#[test]
fn detached_html_document_namespaced_attributes_import_with_metadata() {
    let mut vm = new_storage_test_vm("https://detached-create-html-ns-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('Title');
  doc.body.setAttributeNS('http://example.com/', 'p:name', 'value');
  doc.body.removeAttribute('p:name');
  const removedByQualifiedName = [
    doc.body.getAttribute('p:name') === null,
    doc.body.getAttributeNS('http://example.com/', 'name') === null,
    doc.body.getAttributeNodeNS('http://example.com/', 'name') === null
  ].join(',');
  doc.body.setAttributeNS('http://example.com/', 'p:name', 'value');
  const originalAttr = doc.body.getAttributeNodeNS('http://example.com/', 'name');
  const imported = document.importNode(originalAttr, true);
  const beforeRemove = [
    removedByQualifiedName,
    doc.body.getAttribute('p:name'),
    doc.body.getAttributeNS('http://example.com/', 'name'),
    doc.body.hasAttributeNS('http://example.com/', 'name'),
    originalAttr && originalAttr.name,
    originalAttr && originalAttr.prefix,
    originalAttr && originalAttr.namespaceURI,
    originalAttr && originalAttr.localName,
    imported && imported.prefix,
    imported && imported.namespaceURI,
    imported && imported.localName
  ].join('|');
  doc.body.removeAttributeNS('http://example.com/', 'name');
  return [
    beforeRemove,
    doc.body.getAttribute('p:name') === null,
    doc.body.getAttributeNS('http://example.com/', 'name') === null,
    doc.body.getAttributeNodeNS('http://example.com/', 'name') === null
  ].join('|');
})()
"#,
        )
        .expect("detached createHTMLDocument NS attributes should import");

    assert_eq!(
        result,
        "true,true,true|value|value|true|p:name|p|http://example.com/|name|p|http://example.com/|name|true|true|true"
    );
}

#[test]
fn live_attr_object_cache_uses_private_slot_and_ignores_public_spoofing() {
    let mut vm = new_storage_test_vm("https://attr-cache-private-slot.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const element = document.createElement('div');
  body.appendChild(element);
  element.setAttribute('data-real', 'one');
  element.setAttributeNS('urn:attr-cache', 'p:flag', 'ns-one');
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith('__moliAttrObjectCache'))
    .sort()
    .join(',');
  const named = element.getAttributeNode('data-real');
  const namespaced = element.getAttributeNodeNS('urn:attr-cache', 'flag');
  const afterCacheNames = internalNames(element);
  const fakeCache = Object.create(null);
  fakeCache['data-real'] = {
    name: 'data-real',
    value: 'fake',
    ownerElement: null,
    namespaceURI: null,
    localName: 'data-real'
  };
  Element.prototype.__moliAttrObjectCache = fakeCache;
  element.__moliAttrObjectCache = fakeCache;
  const spoofedOwnNames = internalNames(element);
  const namedAfterSpoof = element.getAttributeNode('data-real');
  const namespacedAfterSpoof = element.getAttributeNodeNS('urn:attr-cache', 'flag');
  element.removeAttribute('data-real');
  element.removeAttributeNS('urn:attr-cache', 'flag');
  return JSON.stringify({
    afterCacheNames,
    spoofedOwnNames,
    sameNamed: namedAfterSpoof === named,
    sameNamespaced: namespacedAfterSpoof === namespaced,
    namedValue: namedAfterSpoof && namedAfterSpoof.value,
    namespacedValue: namespacedAfterSpoof && namespacedAfterSpoof.value,
    namedDetached: named.ownerElement === null && named.value === 'one',
    namespacedDetached: namespaced.ownerElement === null && namespaced.value === 'ns-one',
    namedRemoved: element.getAttributeNode('data-real') === null,
    namespacedRemoved: element.getAttributeNodeNS('urn:attr-cache', 'flag') === null
  });
})()
"#,
        )
        .expect("live Attr cache should ignore public spoofing");

    assert_eq!(
        result,
        r#"{"afterCacheNames":"","spoofedOwnNames":"__moliAttrObjectCache","sameNamed":true,"sameNamespaced":true,"namedValue":"one","namespacedValue":"ns-one","namedDetached":true,"namespacedDetached":true,"namedRemoved":true,"namespacedRemoved":true}"#
    );
}

#[test]
fn detached_document_adopts_live_namespaced_attributes() {
    let mut vm = new_storage_test_vm("https://detached-adopt-live-ns-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createDocument('urn:doc', 'root', null);
  const source = document.createElementNS('urn:source', 's:item');
  source.setAttribute('data-real', 'native');
  source.setAttributeNS('urn:attr', 'a:flag', 'value');
  const realGetAttribute = source.getAttribute;
  const realGetAttributeNames = source.getAttributeNames;
  source.getAttributeNames = () => ['data-fake'];
  source.getAttribute = () => 'tampered';
  const adopted = doc.documentElement.appendChild(source);
  const attr = adopted.getAttributeNodeNS('urn:attr', 'flag');
  return [
    realGetAttribute.call(adopted, 'data-real'),
    realGetAttribute.call(adopted, 'data-fake'),
    realGetAttribute.call(adopted, 'a:flag'),
    adopted.getAttributeNS('urn:attr', 'flag'),
    adopted.hasAttributeNS('urn:attr', 'flag'),
    realGetAttributeNames.call(adopted).join(','),
    attr && attr.name,
    attr && attr.prefix,
    attr && attr.namespaceURI,
    attr && attr.localName,
    attr && attr.value
  ].join('|');
})()
"#,
        )
        .expect("detached documents should preserve adopted live namespaced attributes");

    assert_eq!(
        result,
        "native||value|value|true|data-real,a:flag|a:flag|a|urn:attr|flag|value"
    );
}

#[test]
fn detached_element_clone_preserves_namespaced_attributes() {
    let mut vm = new_storage_test_vm("https://detached-clone-ns-attributes.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createDocument('urn:doc', 'root', null);
  const source = doc.createElementNS('urn:source', 's:item');
  source.setAttributeNS('urn:attr', 'a:flag', 'value');
  const clone = source.cloneNode(false);
  const attr = clone.getAttributeNodeNS('urn:attr', 'flag');
  return [
    clone.getAttributeNames().join(','),
    clone.getAttribute('a:flag'),
    clone.getAttributeNS('urn:attr', 'flag'),
    clone.hasAttributeNS('urn:attr', 'flag'),
    attr && attr.name,
    attr && attr.prefix,
    attr && attr.namespaceURI,
    attr && attr.localName,
    attr && attr.value
  ].join('|');
})()
"#,
        )
        .expect("detached cloneNode should preserve namespaced attributes");

    assert_eq!(
        result,
        "a:flag|value|value|true|a:flag|a|urn:attr|flag|value"
    );
}

#[test]
fn detached_html_template_content_uses_separate_owner_document() {
    let mut vm = new_storage_test_vm("https://detached-template-content-owner.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const descriptorShape = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      typeof descriptor.get,
      descriptor.set === undefined,
      descriptor.enumerable,
      descriptor.configurable
    ].join(",");
  };
  const doc = document.implementation.createHTMLDocument('');
  const template = doc.createElement('template');
  doc.body.appendChild(template);
  template.content.appendChild(doc.createElement('span'));
  const templateContent = template.content;
  const templateContentDeleteResult = delete template.content;
  template.content = doc.createElement('div');
  DOMParser = function() {
    throw new Error('page-tampered DOMParser should not run');
  };
  doc.body.innerHTML = '<template><div>some text</div></template>';
  const parsedTemplate = doc.querySelector('template');
  const parsedContent = parsedTemplate && parsedTemplate.content;
  const parsedContentDeleteResult = parsedTemplate && delete parsedTemplate.content;
  if (parsedTemplate) {
    parsedTemplate.content = doc.createElement('span');
  }
  return [
    template.content.ownerDocument !== doc,
    template.content.ownerDocument.defaultView === null,
    template.content.firstChild.ownerDocument === template.content.ownerDocument,
    template.content.firstChild.localName,
    template.ownerDocument === doc,
    doc.body.childNodes.length,
    doc.body.innerHTML,
    parsedTemplate !== null,
    parsedTemplate && parsedTemplate.content.ownerDocument !== doc,
    parsedTemplate && parsedTemplate.content.ownerDocument.defaultView === null,
    descriptorShape(HTMLTemplateElement.prototype, 'content'),
    Object.prototype.hasOwnProperty.call(template, 'content'),
    template.content === templateContent,
    templateContentDeleteResult,
    Object.keys(template).includes('content'),
    parsedTemplate && descriptorShape(HTMLTemplateElement.prototype, 'content'),
    parsedTemplate && Object.prototype.hasOwnProperty.call(parsedTemplate, 'content'),
    parsedTemplate && parsedTemplate.content === parsedContent,
    parsedContentDeleteResult,
    parsedTemplate && Object.keys(parsedTemplate).includes('content')
  ].join('|');
})()
"#,
        )
        .expect("detached template content owner should evaluate");

    assert_eq!(
        result,
        "true|true|true|span|true|1|<template><div>some text</div></template>|true|true|true|function,true,true,true|false|true|true|false|function,true,true,true|false|true|true|false"
    );
}

#[test]
fn detached_html_template_contents_preserve_html_element_names() {
    let mut vm = new_storage_test_vm("https://template-content-document-kind.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const documents = [
    document.implementation.createHTMLDocument(''),
    new DOMParser().parseFromString('<body></body>', 'text/html')
  ];
  const results = documents.map(doc => {
    const template = doc.createElement('template');
    template.innerHTML =
      '<head><title>outer</title></head><template><head><title>inner</title></head></template>';
    doc.body.appendChild(template);
    const content = template.content;
    const title = content.firstElementChild;
    const nested = content.querySelector('template').content;
    const nestedTitle = nested.firstElementChild;
    return [
      content.ownerDocument !== doc,
      content.ownerDocument.defaultView === null,
      content.ownerDocument.childNodes.length,
      content.ownerDocument.createElement('MiXeD').localName,
      title.ownerDocument === content.ownerDocument,
      title.nodeName,
      title.tagName,
      nestedTitle.ownerDocument === nested.ownerDocument,
      nestedTitle.nodeName,
      nestedTitle.tagName
    ].join('|');
  });
  const xml = new DOMParser().parseFromString(
    '<template xmlns="http://www.w3.org/1999/xhtml"><title>xml</title></template>',
    'application/xhtml+xml'
  );
  const xmlContent = xml.documentElement.content;
  results.push([
    xmlContent.ownerDocument.createElement('MiXeD').localName,
    xmlContent.firstElementChild.nodeName,
    xmlContent.firstElementChild.tagName
  ].join('|'));
  return results.join('\n');
})()
"#,
        )
        .expect("template contents should retain the source document kind");

    assert_eq!(
        result,
        concat!(
            "true|true|0|mixed|true|TITLE|TITLE|true|TITLE|TITLE\n",
            "true|true|0|mixed|true|TITLE|TITLE|true|TITLE|TITLE\n",
            "MiXeD|title|title"
        )
    );
}

#[test]
fn template_contents_use_the_document_interface_with_source_document_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://template-content-interface.test/",
        r#"<!doctype html><body>
          <template id="parsed"><div>main</div></template>
          <iframe></iframe>
        </body>"#,
    );

    let result = vm
        .eval(
            r#"(() => {
  const check = (ok, label) => { if (!ok) throw Error(label); };
  const child = document.querySelector('iframe').contentDocument;
  child.open();
  child.write('<!doctype html><body><template id="parsed"><div>child</div></template>');
  child.close();
  const documents = [
    ['main', document],
    ['child', child],
    ['created', document.implementation.createHTMLDocument('')],
    ['parsed', new DOMParser().parseFromString('<body></body>', 'text/html')]
  ];
  const checkTemplate = (template, label, html) => {
    const owner = template.content.ownerDocument;
    check(Object.prototype.toString.call(owner) === '[object Document]', label + ' interface');
    check(owner.defaultView === null, label + ' inert');
    check(owner.createElement('DIV').localName === (html ? 'div' : 'DIV'), label + ' kind');
  };
  for (const [label, doc] of documents) {
    check(Object.prototype.toString.call(doc) === '[object HTMLDocument]', label + ' normal interface');
    checkTemplate(doc.createElement('template'), label + ' created', true);
    const host = doc.createElement('div');
    host.innerHTML = '<template><div>content</div></template>';
    checkTemplate(host.firstElementChild, label + ' fragment parsed', true);
    const parsed = doc.querySelector('#parsed');
    if (label === 'main' || label === 'child') {
      check(parsed !== null, label + ' parsed fixture');
      checkTemplate(parsed, label + ' document parsed', true);
    }
  }
  const xml = new DOMParser().parseFromString(
    '<template xmlns="http://www.w3.org/1999/xhtml"><title>xml</title></template>',
    'application/xhtml+xml'
  );
  check(Object.prototype.toString.call(xml) === '[object Document]', 'normal XML interface');
  checkTemplate(xml.documentElement, 'XML template', false);
  return 'ok';
})()"#,
        )
        .expect("inert document interfaces should be independent of HTML/XML semantics");

    assert_eq!(result, "ok");
}

#[test]
fn template_contents_share_an_inert_document_with_independent_url_and_clone_state() {
    let mut vm = new_parsed_test_vm(
        "https://template-owner-sharing.test/page",
        "<!doctype html><head><base href='https://template-assets.test/'></head><body><iframe></iframe>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const check = (ok, label) => { if (!ok) throw Error(label); };
      const ns = 'http://www.w3.org/1999/xhtml';
      const checkInterface = (source, clone) => {
        check(Object.prototype.toString.call(clone) === Object.prototype.toString.call(source), 'clone brand');
        check(clone.constructor === source.constructor, 'clone constructor');
        check(Object.getPrototypeOf(clone) === Object.getPrototypeOf(source), 'clone prototype');
        for (const type of [Document, HTMLDocument, XMLDocument]) {
          check((clone instanceof type) === (source instanceof type), 'clone instanceof ' + type.name);
        }
      };
      const documents = [document, document.querySelector('iframe').contentDocument,
        document.implementation.createHTMLDocument(''),
        new DOMParser().parseFromString('<body></body>', 'text/html'),
        new DOMParser().parseFromString('<root/>', 'application/xml')];
      const owners = [];
      for (const doc of documents) {
        const first = doc.createElementNS(ns, 'template');
        const second = doc.createElementNS(ns, 'template');
        const inert = first.content.ownerDocument;
        check(inert !== doc, 'separate owner');
        check(inert === second.content.ownerDocument, 'shared owner');
        check(inert === inert.createElementNS(ns, 'template').content.ownerDocument, 'nested owner');
        check(inert.URL === 'about:blank' && inert.documentURI === 'about:blank', 'inert URL');
        check(inert.baseURI === 'about:blank' && inert.defaultView === null, 'inert base and window');
        const clone = doc.cloneNode(false);
        checkInterface(doc, clone);
        check(clone.createElementNS(ns, 'template').content.ownerDocument !== inert, 'document clone owner');
        for (const deep of [false, true]) {
          const inertClone = inert.cloneNode(deep);
          checkInterface(inert, inertClone);
          check(inertClone.createElement('MiXeD').localName === inert.createElement('MiXeD').localName, 'clone kind');
          const cloneOwner = inertClone.createElementNS(ns, 'template').content.ownerDocument;
          check(cloneOwner !== inert && cloneOwner !== inertClone, 'inert clone is a new ordinary document');
          const repeatedClone = inertClone.cloneNode(deep);
          checkInterface(inertClone, repeatedClone);
          const repeatedOwner = repeatedClone.createElementNS(ns, 'template').content.ownerDocument;
          check(repeatedOwner !== cloneOwner && repeatedOwner !== repeatedClone, 'repeated clone owner');
        }
        owners.push(inert);
      }
      check(new Set(owners).size === documents.length, 'different source documents');
      const template = document.createElement('template');
      template.innerHTML = '<a href="relative">link</a><template><span>nested</span></template>';
      const link = template.content.firstElementChild;
      const nested = template.content.lastElementChild;
      check(nested.content.ownerDocument === template.content.ownerDocument, 'parsed nested owner');
      check(link.baseURI === 'about:blank' && link.href === 'relative', 'inert relative URL');
      document.body.appendChild(link);
      check(link.baseURI === 'https://template-assets.test/', 'adopted base URI');
      check(link.href === 'https://template-assets.test/relative', 'adopted relative URL');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn template_adoption_retargets_associated_contents_and_shadow_trees() {
    let mut vm = new_parsed_test_vm(
        "https://template-owner-adoption.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const check = (ok, label) => { if (!ok) throw Error(label); };
      const source = document.implementation.createHTMLDocument('');
      const child = document.querySelector('iframe').contentDocument;
      const xml = new DOMParser().parseFromString('<root/>', 'application/xml');
      const template = source.createElement('template');
      template.innerHTML = '<div>text<template><span>nested</span></template></div><section></section>';
      const content = template.content;
      const div = content.firstChild;
      const text = div.firstChild;
      const nested = div.lastChild;
      const nestedContent = nested.content;
      const shadowHost = content.lastChild;
      const shadow = shadowHost.attachShadow({mode: 'open'});
      shadow.innerHTML = '<template><b>shadow nested</b></template>';
      const shadowTemplate = shadow.firstChild;
      const checkOwner = doc => {
        const owner = doc.createElementNS('http://www.w3.org/1999/xhtml', 'template').content.ownerDocument;
        check(template.ownerDocument === doc, 'principal owner');
        check(template.content === content && nested.content === nestedContent, 'fragment identity');
        for (const node of [content, div, text, nested, nestedContent, nestedContent.firstChild,
          shadowHost, shadow, shadowTemplate, shadowTemplate.content, shadowTemplate.content.firstChild]) {
          check(node.ownerDocument === owner, 'associated owner ' + node.nodeName);
          check(!node.isConnected, 'contents remain disconnected ' + node.nodeName);
        }
      };
      for (const doc of [document, child, source]) {
        doc.body.appendChild(template);
        checkOwner(doc);
        const copy = doc.importNode(template, true);
        check(copy.content.ownerDocument === content.ownerDocument, 'import owner');
        check(copy.content.querySelector('template').content.ownerDocument === content.ownerDocument, 'nested import owner');
      }
      xml.adoptNode(template);
      checkOwner(xml);
      check(content.ownerDocument.createElement('MiXeD').localName === 'MiXeD', 'XML owner semantics');
      document.adoptNode(template);
      checkOwner(document);
      check(content.ownerDocument.createElement('MiXeD').localName === 'mixed', 'HTML owner semantics');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn template_content_host_rejects_insertion_cycles_after_adoption() {
    let mut vm = new_storage_test_vm("https://template-content-host.test/");

    let result = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const parent = document.createElement('div');
  const template = document.createElement('template');
  template.innerHTML = '<span>content</span>';
  parent.appendChild(template);
  document.body.appendChild(parent);
  const content = template.content;
  const span = content.firstChild;
  const errorName = callback => {
    try {
      callback();
      return 'none';
    } catch (error) {
      return error.name;
    }
  };
  const attempts = () => [
    errorName(() => content.appendChild(parent)),
    errorName(() => content.appendChild(template)),
    errorName(() => span.appendChild(parent)),
    errorName(() => span.appendChild(template))
  ];
  const beforeAdoption = attempts();
  const newDocument = document.implementation.createHTMLDocument('');
  const adopted = newDocument.adoptNode(content);
  const afterAdoption = attempts();
  newDocument.body.appendChild(content);
  return [
    ...beforeAdoption,
    adopted === content,
    content.ownerDocument === newDocument,
    ...afterAdoption,
    content.firstChild === null,
    span.parentNode === newDocument.body,
    template.parentNode === parent
  ].join('|');
})()
"#,
        )
        .expect("template content host hierarchy probe should evaluate");

    assert_eq!(
        result,
        "HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|true|true|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|true|true|true"
    );
}

#[test]
fn detached_html_image_decode_uses_prototype_method() {
    let mut vm = new_storage_test_vm("https://detached-image-decode-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('');
  const image = doc.createElement('img');
  const descriptor = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
  return [
    typeof image.decode,
    descriptor.value === image.decode,
    descriptor.value.name,
    descriptor.value.length,
    descriptor.enumerable,
    descriptor.writable,
    descriptor.configurable,
    Object.keys(HTMLImageElement.prototype).includes('decode'),
    Object.keys(image).includes('decode'),
    Object.prototype.hasOwnProperty.call(image, 'decode'),
    typeof image.decode().then
  ].join('|');
})()
"#,
        )
        .expect("detached image decode surface should evaluate");

    assert_eq!(
        result,
        "function|true|decode|0|true|true|true|true|false|false|function"
    );
}

#[test]
fn html_fragment_form_context_respects_tree_and_template_boundaries() {
    let mut vm = new_storage_html_test_vm("https://fragment-form.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const source = '<form id="nested"><output>hi</output></form>';
  const outer = document.body.appendChild(document.createElement('form'));
  outer.id = 'outer';
  const other = document.body.appendChild(document.createElement('form'));
  other.id = 'other';
  const descriptions = [];
  function record(root) {
    const output = root.querySelector('output');
    descriptions.push((root.querySelector('form') ? 'nested' : 'flat') +
                      ':' + (output.form ? output.form.id : '-'));
  }
  outer.innerHTML = source;
  record(outer);
  const box = outer.appendChild(document.createElement('div'));
  const range = document.createRange();
  range.selectNodeContents(box);
  const fragment = range.createContextualFragment(source);
  record(fragment);
  box.appendChild(fragment);
  record(box);
  box.innerHTML = source.replace('<output>', '<output form="other">');
  record(box);
  const shadow = box.attachShadow({mode: 'open'});
  shadow.innerHTML = source;
  record(shadow);
  const inside = shadow.appendChild(document.createElement('div'));
  inside.innerHTML = source;
  record(inside);
  const template = outer.appendChild(document.createElement('template'));
  template.innerHTML = source;
  record(template.content);
  const inertForm = template.content.ownerDocument.createElement('form');
  inertForm.innerHTML = source;
  record(inertForm);
  box.innerHTML = '</form>' + source;
  record(box);
  return descriptions.join('|');
})()
"#,
        )
        .expect("fragment parsing with an inclusive form ancestor");
    assert_eq!(
        result,
        "flat:outer|flat:-|flat:outer|flat:other|flat:-|nested:nested|flat:-|nested:nested|nested:nested"
    );
}

#[test]
fn frameset_inner_html_ignores_parser_inserted_template() {
    let mut vm = new_storage_test_vm("https://frameset-template-fragment.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frameset = document.createElement('frameset');
  frameset.innerHTML = '<template>some text</template><!--keep--><template>second</template><frame>';
  const parsedTemplate = frameset.querySelector('template');
  const parsedRoots = frameset.innerHTML;
  const template = document.createElement('template');
  frameset.appendChild(template);
  const detached = document.implementation.createHTMLDocument('');
  const detachedFrameset = detached.createElement('frameset');
  detachedFrameset.innerHTML = '<template>some text</template>';
  const detachedParsedTemplate = detachedFrameset.querySelector('template');
  detachedFrameset.appendChild(detached.createElement('template'));
  return [
    parsedTemplate === null,
    parsedRoots,
    frameset.querySelectorAll('template').length,
    detachedParsedTemplate === null,
    detachedFrameset.querySelectorAll('template').length
  ].join('|');
})()
"#,
        )
        .expect("frameset innerHTML template handling should evaluate");

    // The frameset insertion mode preserves the space in "some text".
    assert_eq!(result, "true| <!--keep--><frame>|1|true|1");
}

#[test]
fn html_reflection_regression_slice_matches_wpt_expectations() {
    let mut vm = new_storage_test_vm("https://reflection-regression-slice.test/path/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  form.acceptCharset = 'utf-8';
  form.setAttribute('autocomplete', 'OFF');
  const formAutocomplete = form.autocomplete;

  const hr = document.createElement('hr');
  hr.color = 'red';
  hr.noShade = true;
  hr.size = '4';

  const script = document.createElement('script');
  script.crossOrigin = undefined;
  const scriptMissing = script.getAttribute('crossorigin') === null && script.crossOrigin === null;
  script.setAttribute('crossorigin', 'invalid');
  const scriptInvalid = script.crossOrigin;
  script.setAttribute('src', '');

  const img = document.createElement('img');
  img.crossOrigin = undefined;
  const imgMissing = img.getAttribute('crossorigin') === null && img.crossOrigin === null;
  img.setAttribute('crossorigin', '');
  const imgEmpty = img.crossOrigin;
  img.setAttribute('src', '');
  img.isMap = true;
  img.width = 2147483648;

  const mod = document.createElement('ins');
  mod.setAttribute('cite', ' foo ');

  const a = document.createElement('a');
  a.href = '';

  return [
    form.getAttribute('accept-charset'),
    form.acceptCharset,
    formAutocomplete,
    hr.getAttribute('color'),
    hr.color,
    hr.noShade,
    hr.size,
    scriptMissing,
    scriptInvalid,
    script.src === location.href,
    imgMissing,
    imgEmpty,
    img.isMap,
    img.getAttribute('width'),
    mod.cite,
    a.protocol,
    a.host,
    a.pathname,
    img.src === location.href
  ].join('|');
})()
"#,
        )
        .expect("HTML reflection regression slice should evaluate");

    assert_eq!(
        result,
        "utf-8|utf-8|off|red|red|true|4|true|anonymous|true|true|anonymous|true|0|https://reflection-regression-slice.test/path/foo|https:|reflection-regression-slice.test|/path/page.html|true"
    );
}

#[test]
fn range_insert_node_rejects_ancestor_without_splitting_text() {
    let mut vm = new_storage_test_vm("https://range-insert-node-hierarchy.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const p = document.createElement('p');
  p.textContent = 'abc';
  (document.body || document.documentElement || document).appendChild(p);
  const text = p.firstChild;
  const range = document.createRange();
  range.setStart(text, 0);
  range.setEnd(text, 0);
  Node.prototype.contains = () => false;
  let thrown = null;
  try {
    range.insertNode(p);
  } catch (e) {
    thrown = e;
  }
  return [
    thrown && thrown.name,
    thrown && thrown.code,
    p.firstChild === text,
    text.data,
    p.childNodes.length,
    range.startContainer === text,
    range.startOffset
  ].join('|');
})()
"#,
        )
        .expect("Range.insertNode should reject ancestor insertion before text split");

    assert_eq!(result, "HierarchyRequestError|3|true|abc|1|true|0");
}

#[test]
fn detached_templates_share_their_inert_owner_document() {
    let mut vm = new_storage_test_vm("https://detached-template-shared-owner.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('');
  const first = doc.createElement('template');
  const second = doc.createElement('template');
  const owner = first.content.ownerDocument;
  const nested = owner.createElement('template');
  first.content.append(nested);
  return [
    owner !== doc,
    owner.defaultView === null,
    Object.prototype.toString.call(owner) === '[object Document]',
    owner instanceof Document,
    !(owner instanceof HTMLDocument),
    second.content.ownerDocument === owner,
    nested.ownerDocument === owner,
    nested.content.ownerDocument === owner,
    nested.content.ownerDocument.defaultView === null
  ].join('|');
})()
"#,
        )
        .expect("detached templates should share one inert owner document");

    assert_eq!(result, "true|true|true|true|true|true|true|true|true");
}

#[test]
fn attribute_node_replacement_changes_prefix_without_reordering() {
    let mut vm = new_storage_test_vm("https://attribute-node-replacement.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:attribute-test';
  return [document, document.implementation.createHTMLDocument('')].every(doc => {
    const element = doc.createElement('div');
    element.setAttributeNS(namespace, 'p:id', 'same');
    element.setAttributeNS(null, 'id', 'plain');
    const old = element.getAttributeNodeNS(namespace, 'id');
    element.setAttributeNS(namespace, 'q:id', 'same');
    if (old.prefix !== 'p' || element.getAttribute('p:id') !== 'same') return false;

    const replacement = doc.createAttributeNS(namespace, 'id');
    replacement.value = 'same';
    return element.attributes.setNamedItemNS(replacement) === old &&
      old.ownerElement === null && old.prefix === 'p' &&
      replacement.ownerElement === element &&
      element.getAttribute('p:id') === null &&
      element.getAttributeNode('id') === replacement &&
      element.getAttributeNS(null, 'id') === 'plain' &&
      element.attributes[0] === replacement;
  });
})()
"#,
        )
        .expect("replace equal-value attributes in both document types");
    assert_eq!(result, "true");
}

#[test]
fn adopt_and_import_attribute_nodes_preserve_identity_and_code_units() {
    let mut vm = new_storage_test_vm("https://attribute-node-transfer.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const other = document.implementation.createHTMLDocument('');
  const namespace = 'urn:attribute-test';
  for (const source of [document, other]) {
    for (const target of [document, other]) {
      for (const attached of [false, true]) {
        // Attaching namespaced Attrs currently normalizes unmatched surrogates.
        const value = attached ? 'a\uD83D\uDE00b' : 'a\uD800b';
        const owner = source.createElement('div');
        const attr = source.createAttributeNS(namespace, 'p:item');
        attr.value = value;
        if (attached) owner.setAttributeNodeNS(attr);

        const copy = target.importNode(attr, true);
        if (copy === attr || copy.ownerDocument !== target || copy.ownerElement !== null ||
            copy.namespaceURI !== namespace || copy.prefix !== 'p' || copy.value !== value ||
            attr.ownerDocument !== source || attr.ownerElement !== (attached ? owner : null)) {
          return 'import';
        }

        const observer = new MutationObserver(() => {});
        observer.observe(owner, { attributes: true, attributeOldValue: true });
        if (target.adoptNode(attr) !== attr || attr.ownerDocument !== target ||
            attr.ownerElement !== null || attr.name !== 'p:item' || attr.value !== value ||
            owner.hasAttributeNS(namespace, 'item')) {
          return 'adopt';
        }
        const records = observer.takeRecords();
        observer.disconnect();
        if (records.length !== Number(attached) ||
            (attached && (records[0].target !== owner || records[0].oldValue !== value ||
              records[0].attributeName !== 'item' || records[0].attributeNamespace !== namespace))) {
          return 'mutation';
        }
      }
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("transfer Attr nodes between native documents");

    assert_eq!(result, "ok");
}

#[test]
fn attribute_setters_convert_once_before_validating_windowless_document_names() {
    let mut vm = new_storage_html_test_vm(
        "https://attribute-setters-convert-once-before-validating-windowless-document-names.test/",
    );
    let result = vm.eval(r#"
        (() => {
          for (const doc of [document, document.implementation.createHTMLDocument(""),
                             new DOMParser().parseFromString("<root/>", "application/xml")]) {
            const node = doc.createElement("test");
            for (const method of ["setAttribute", "setAttributeNS"]) {
              const log = [];
              const record = value => ({toString() { log.push(value); return value; }});
              const ns = method === "setAttributeNS" ? [record("urn:test")] : [];
              const marker = {};
              try {
                node[method](...ns, record("invalid name"), {toString() { log.push("value"); throw marker; }});
                return false;
              } catch (error) {
                if (error !== marker) return false;
              }
              if (log.join("|") !== (ns.length ? "urn:test|invalid name|value" : "invalid name|value")) return false;
              log.length = 0;
              try { node[method](...ns, record("name")); return false; }
              catch (error) { if (error.name !== "TypeError" || log.length !== 0) return false; }
              node[method](...ns, record("name"), record("ok"));
              if (node.getAttributeNS(ns.length ? "urn:test" : null, "name") !== "ok" ||
                  log.join("|") !== (ns.length ? "urn:test|name|ok" : "name|ok")) return false;
            }
            node.setAttributeNS(null, "plain", "value");
            if (node.getAttributeNS(null, "plain") !== "value") return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn fragment_query_methods_require_one_selector_on_both_document_kinds() {
    let mut vm = new_storage_html_test_vm("https://fragment-selector-signatures.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            for (const doc of [document, document.implementation.createHTMLDocument('')]) {
                const fragment = doc.createDocumentFragment();
                const match = fragment.appendChild(doc.createElement('span'));
                for (const name of ['querySelector', 'querySelectorAll']) {
                    const query = fragment[name];
                    if (query.length !== 1) return name + ' arity';
                    try {
                        query.call(fragment);
                        return name + ' missing argument';
                    } catch (error) {
                        if (!(error instanceof TypeError)) throw error;
                    }
                    let calls = 0;
                    const result = query.call(fragment, { toString() { calls++; return 'span'; } });
                    if (calls !== 1) return name + ' conversion';
                    if (name === 'querySelector') {
                        if (result !== match) return 'first match';
                    } else {
                        match.remove();
                        if (result.length !== 1 || result[0] !== match) return 'static list';
                    }
                }
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_wrappers_inherit_dom_members_and_keep_author_properties_when_moved() {
    let mut vm = new_storage_html_test_vm("https://detached-properties.test/");
    let result = vm
        .eval(
            r#"(() => {
                const doc = document.implementation.createHTMLDocument("");
                for (const [node, names] of [
                    [doc.createElement("select"), ["item", "remove", "options", "length"]],
                    [doc.createElement("input"), ["value", "checked", "form"]],
                    [doc.createElement("section"), ["title", "matches", "querySelector"]],
                    [doc.createTextNode("hi"), ["data", "length", "parentElement"]],
                    [doc.createComment("hi"), ["data", "parentNode"]],
                ]) {
                    for (const name of names) {
                        if (!(name in node) || Object.hasOwn(node, name)) return name + " shadowed";
                        Object.defineProperty(node, name, {configurable: true, value: node});
                    }
                    doc.body.appendChild(node);
                    document.body.appendChild(node);
                    doc.adoptNode(node);
                    for (const name of names) {
                        if (node[name] !== node || !Object.hasOwn(node, name)) return name + " lost";
                    }
                }
                return "ok";
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_nodes_inherit_their_interface_tag() {
    let mut vm = new_storage_html_test_vm("https://detached-tag.test/");
    let result = vm.eval(r#"(() => {
        const doc = document.implementation.createHTMLDocument('');
        const xml = document.implementation.createDocument('urn:example', 'root');
        const tag = Symbol.toStringTag;
        const host = doc.createElement('div');
        for (const [node, name] of [
            [doc, 'HTMLDocument'], [xml, 'XMLDocument'], [xml.documentElement, 'Element'],
            [doc.createElement('input'), 'HTMLInputElement'],
            [doc.createElement('select'), 'HTMLSelectElement'],
            [doc.createElement('form'), 'HTMLFormElement'],
            [doc.createElementNS('http://www.w3.org/2000/svg', 'circle'), 'SVGCircleElement'],
            [doc.createElementNS('http://www.w3.org/1998/Math/MathML', 'mrow'), 'MathMLElement'],
            [doc.implementation.createDocumentType('html', '', ''), 'DocumentType'],
            [host.attachShadow({mode: 'open'}), 'ShadowRoot'],
        ]) {
            if (Object.hasOwn(node, tag) || node[tag] !== name) return name;
        }
        Object.defineProperty(HTMLInputElement.prototype, tag, {configurable: true, value: 'Override'});
        const input = doc.createElement('input');
        if (Object.prototype.toString.call(input) !== '[object Override]') return 'overridden';
        Object.defineProperty(input, tag, {value: 'own'});
        document.adoptNode(input);
        return input[tag] === 'own' ? 'ok' : 'adopted';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_doctypes_and_shadow_roots_use_their_own_interface_prototypes() {
    let mut vm = new_storage_html_test_vm("https://detached-prototypes.test/");
    let result = vm
        .eval(
            r#"(() => {
        const doc = document.implementation.createHTMLDocument('');
        const type = doc.implementation.createDocumentType('html', '', '');
        for (const node of [type, type.cloneNode(), doc.doctype.cloneNode()]) {
            if (Object.getPrototypeOf(node) !== DocumentType.prototype ||
                node.remove !== DocumentType.prototype.remove ||
                node.cloneNode !== Node.prototype.cloneNode ||
                'append' in node || 'replaceChildren' in node) return 'doctype';
        }
        doc.doctype.remove();
        if (doc.doctype !== null) return 'remove';
        const host = doc.body.appendChild(doc.createElement('div'));
        const root = host.attachShadow({mode: 'open'});
        if (Object.getPrototypeOf(root) !== ShadowRoot.prototype ||
            root.getRootNode !== Node.prototype.getRootNode ||
            root.append !== DocumentFragment.prototype.append ||
            'remove' in root || 'before' in root || 'replaceWith' in root) return 'shadow';
        root.append('hello', doc.createElement('i'));
        if (root.getRootNode() !== root || root.getRootNode({composed: true}) !== doc ||
            root.lastChild.getRootNode() !== root || root.textContent !== 'hello') return 'root';
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_elements_use_the_document_realm_without_reading_default_view() {
    let mut vm = new_storage_html_test_vm("https://detached-realm.test/");
    let result = vm.eval(r#"(() => {
        const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const doc = w.document.implementation.createHTMLDocument('');
        let reads = 0;
        Object.defineProperty(doc, 'defaultView', {get() { ++reads; return window; }, configurable: true});
        globalThis.detachedInput = Document.prototype.createElement.call(doc, 'input');
        for (const node of [detachedInput, Node.prototype.cloneNode.call(detachedInput)]) {
            if (node.ownerDocument !== doc || Object.getPrototypeOf(node) !== w.HTMLInputElement.prototype) return 'realm';
        }
        Object.defineProperty(doc, 'defaultView', {get() { throw Error('public defaultView'); }});
        for (const [node, ctor] of [
            [doc.createElement('form'), w.HTMLFormElement],
            [doc.createElement('select'), w.HTMLSelectElement],
            [doc.createElementNS('http://www.w3.org/2000/svg', 'circle'), w.SVGCircleElement],
        ]) {
            if (Object.getPrototypeOf(node) !== ctor.prototype) return ctor.name;
        }
        return reads === 0 ? 'ok' : 'observed';
    })()"#).unwrap();
    assert_eq!(result, "ok");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "detachedInput");
        let input = global.get(scope, key.into()).unwrap();
        let (template, _) = crate::context_bootstrap::IntrinsicInterface::constructor_template(
            scope,
            "HTMLInputElement",
        )?;
        assert!(template.has_instance(input));
        Ok(())
    })
    .unwrap();
}

#[test]
fn named_and_indexed_nodes_share_their_intrinsic_template_in_each_realm() {
    let mut vm = new_storage_html_test_vm("https://node-template.test/");
    let result = vm.eval(r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const wrappers = globalThis.wrappers = [];
        for (const w of [window, child]) {
            const detached = w.document.implementation.createHTMLDocument('');
            for (const doc of [w.document, detached]) {
                const form = doc.createElement('form');
                const select = doc.createElement('select');
                const option = doc.createElement('option');
                select.name = 'choice';
                select.append(option);
                form.append(select);
                doc.body.append(form);
                if (form.choice !== select || form[0] !== select || select[0] !== option) return 'handler';
                for (const [node, ctor] of [
                    [doc, w.HTMLDocument], [form, w.HTMLFormElement], [select, w.HTMLSelectElement],
                ]) {
                    if (Object.getPrototypeOf(node) !== ctor.prototype) return ctor.name;
                    wrappers.push(node);
                }
            }
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "wrappers");
        let wrappers =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        assert_eq!(wrappers.length(), 12);
        for i in 0..wrappers.length() {
            let name = ["HTMLDocument", "HTMLFormElement", "HTMLSelectElement"][i as usize % 3];
            let (template, _) =
                crate::context_bootstrap::IntrinsicInterface::constructor_template(scope, name)?;
            let value = wrappers.get_index(scope, i).unwrap();
            assert!(template.has_instance(value), "{name} at index {i}");
        }
        Ok(())
    })
    .unwrap();
}
