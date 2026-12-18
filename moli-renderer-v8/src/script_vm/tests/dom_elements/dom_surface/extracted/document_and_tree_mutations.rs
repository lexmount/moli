use super::*;

#[test]
fn attr_owner_document_tracks_element_adoption() {
    let mut vm = new_storage_test_vm("https://attr-owner-document.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const div = document.createElement("div");
  div.id = "target";
  const attr = div.attributes[0];
  const other = document.implementation.createHTMLDocument("");
  other.body.appendChild(div);
  const created = other.createAttribute("data-created");
  return [
    attr.ownerDocument === other,
    div.attributes[0].ownerDocument === other,
    created.ownerDocument === other
  ].join("|");
})()
"#,
        )
        .expect("Attr ownerDocument adoption probe should evaluate");

    assert_eq!(result, "true|true|true");
}

#[test]
fn positional_html_distinguishes_detached_nodes_from_invalid_parents() {
    let mut vm = new_storage_html_test_vm("https://positional-html.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument("");
  const comment = doc.appendChild(doc.createComment("ref"));
  const fragment = doc.createDocumentFragment();
  const element = fragment.appendChild(doc.createElement("span"));
  const template = doc.createElement("template");
  const directChild = template.appendChild(doc.createTextNode("direct"));
  const html = doc.createElement("html");
  const child = html.appendChild(doc.createComment("child"));
  const detached = doc.createElement("i");
  for (const verb of ["before", "after", "replaceWith"]) {
    for (const suffix of ["HTML", "HTMLUnsafe"]) {
      const method = verb + suffix;
      const stream = "stream" + method[0].toUpperCase() + method.slice(1);
      if (detached[method]("<b>ignored</b>") !== undefined || detached.parentNode)
        return method + " changed a detached node";

      for (const ref of [comment, element, doc.head, doc.body, child, directChild]) {
        const parent = ref.parentNode;
        const children = [...parent.childNodes];
        for (const name of [method, stream]) {
          try {
            if (name === stream) ref[name]();
            else ref[name]("<b>ignored</b>");
            return name + " accepted " + parent.nodeName;
          } catch (e) {
            if (!(e instanceof DOMException) || e.name !== "HierarchyRequestError") throw e;
          }
          if (parent.childNodes.length !== children.length ||
              children.some((node, i) => parent.childNodes[i] !== node))
            return name + " changed " + parent.nodeName;
        }
      }
    }
  }

  template.content.append(element);
  element.afterHTML("<b>inserted</b>");
  doc.body.append(template.content);
  return doc.body.innerHTML;
})()
"#,
        )
        .expect("sibling HTML insertion should validate the parent before mutating the tree");

    assert_eq!(result, "<span></span><b>inserted</b>");
}

#[test]
fn parent_node_append_prepend_validate_before_fragment_conversion() {
    let mut vm = new_storage_test_vm("https://parent-node-validation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return "no-throw";
    } catch (error) {
      return error && error.name;
    }
  };
  const appendDoc = document.implementation.createHTMLDocument("title");
  const appendAncestor = probe(() => appendDoc.body.append(appendDoc.documentElement));
  const appendBodyPreserved = appendDoc.body && appendDoc.body.parentNode === appendDoc.documentElement;

  const prependDoc = document.implementation.createHTMLDocument("title");
  const prependAncestor = probe(() => prependDoc.body.prepend(prependDoc.documentElement));
  const prependBodyPreserved = prependDoc.body && prependDoc.body.parentNode === prependDoc.documentElement;

  const doc = document.implementation.createHTMLDocument("title");
  const otherDoc = document.implementation.createHTMLDocument("other");
  const documentNode = probe(() => doc.append(otherDoc));
  const doctypeIntoElement = probe(() => doc.createElement("a").append(doc.doctype));
  const duplicateDoctype = probe(() => doc.append(doc.doctype.cloneNode()));

  return [
    appendAncestor,
    appendBodyPreserved,
    prependAncestor,
    prependBodyPreserved,
    documentNode,
    doctypeIntoElement,
    duplicateDoctype
  ].join("|");
})()
"#,
        )
        .expect("ParentNode pre-insertion validation probe should evaluate");

    assert_eq!(
        result,
        "HierarchyRequestError|true|HierarchyRequestError|true|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError"
    );
}
#[test]
fn small_static_nodelist_array_indexof_remains_fast_after_length_tamper() {
    let mut vm = new_parsed_test_vm(
        "https://example.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.createElement("div");
  for (let i = 0; i < 100; i++) {
    const span = document.createElement("span");
    span.className = "hit";
    root.appendChild(span);
  }
  document.body.appendChild(root);
  const nodes = root.querySelectorAll(".hit");
  const target = nodes[50];
  let before = -1;
  let after = -1;
  const { indexOf } = Array.prototype;
  for (let i = 0; i < 1000; i++) {
    before = indexOf.call(nodes, target);
  }
  Object.defineProperty(nodes, "length", { get() { return 10; } });
  for (let i = 0; i < 1000; i++) {
    after = indexOf.call(nodes, target);
  }
  return before + "|" + after;
})()
"#,
        )
        .expect("static NodeList Array#indexOf probe should evaluate");

    assert_eq!(result, "50|-1");
}
#[test]
fn static_nodelist_length_preserves_brand_live_queries_and_author_overrides() {
    let mut vm = new_parsed_test_vm(
        "https://nodelist-length.test/",
        "<!doctype html><html><body></body></html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const getLength = Object.getOwnPropertyDescriptor(NodeList.prototype, 'length').get;
  const check = (condition, message) => { if (!condition) throw Error(message); };
  const rejects = receiver => {
    try { getLength.call(receiver); } catch (error) { return error instanceof TypeError; }
    return false;
  };
  const readLength = nodes => {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += nodes.length;
    return sum;
  };
  for (const size of [0, 1, 100, 1000, 1001, 1100]) {
    const root = document.createElement('div');
    root.innerHTML = '<span></span>'.repeat(size);
    document.body.append(root);
    const nodes = root.querySelectorAll('span');
    const live = root.childNodes;
    const first = root.firstChild;
    const last = root.lastChild;
    const item = NodeList.prototype.item;
    check(!Object.hasOwn(nodes, 'length') && readLength(nodes) === size * 1000, 'static length');
    root.replaceChildren();
    check(getLength.call(nodes) === size && getLength.call(live) === 0, 'snapshot and live length');
    check(nodes.item(0) === first && live.item(0) === null, 'snapshot and live item');
    if (size) {
      check(nodes[size - 1] === last && nodes.item(size - 1) === last, 'last retained node');
      check(Array.from(nodes).at(-1) === last, 'iterated retained node');
    }
    check(rejects({}) && rejects(Object.create(nodes)), 'forged receiver');
    let traps = 0;
    check(rejects(new Proxy(nodes, {get() { ++traps; }})) && traps === 0, 'author proxy');
    check(rejects(root.children), 'unrelated collection');
    Object.defineProperty(nodes, 'length', {get() { return 10; }, configurable: true});
    check(readLength(nodes) === 10000 && getLength.call(nodes) === size, 'own length override');
    delete nodes.length;
    Object.setPrototypeOf(nodes, {get length() { return 7; }});
    check(readLength(nodes) === 7000 && getLength.call(nodes) === size, 'prototype override');
    check(item.call(nodes, 0) === first, 'borrowed item after prototype override');
    root.remove();
  }
  const detached = document.implementation.createHTMLDocument('');
  const snapshot = detached.querySelectorAll('body');
  check(getLength.call(snapshot) === 1 && snapshot.item(0) === detached.body, 'detached snapshot');
  const frame = document.body.appendChild(document.createElement('iframe'));
  const child = frame.contentWindow;
  const childLength = Object.getOwnPropertyDescriptor(child.NodeList.prototype, 'length').get;
  const childNodes = child.document.querySelectorAll('html');
  const childRoot = child.document.documentElement;
  check(getLength.call(childNodes) === 1, 'borrowed parent getter');
  check(childLength.call(document.querySelectorAll('iframe')) === 1, 'borrowed child getter');
  Object.setPrototypeOf(childNodes, null);
  check(NodeList.prototype.item.call(childNodes, 0) === childRoot, 'borrowed item across realms');
  check(rejects(childRoot.children), 'child HTMLCollection');
  frame.remove();
  const nodes = document.querySelectorAll('span');
  Object.defineProperty(NodeList.prototype, 'length', {get() { return 23; }, configurable: true});
  check(readLength(nodes) === 23000 && getLength.call(nodes) === 0, 'interface prototype override');
  return 'ok';
})()
"#,
        )
        .expect("NodeList length keeps its Web IDL behavior across native storage paths");
    assert_eq!(result, "ok");
}
#[test]
fn main_document_static_nodelist_reads_preserve_wrapper_identity() {
    let markup = format!(
        "<!doctype html><html><body>{}</body></html>",
        "<span class=hit></span>".repeat(1_100)
    );
    let mut vm = new_parsed_test_vm("https://example.test/", &markup);

    let result = vm
        .eval(
            r#"
(() => {
  const nodes = document.querySelectorAll(".hit");
  let nodeTypeSum = 0;
  for (let round = 0; round < 2; round++) {
    for (let index = 0; index < nodes.length; index++) {
      nodeTypeSum += nodes[index].nodeType;
    }
  }
  return `${nodes.length}|${nodeTypeSum}|${nodes[0] === nodes[0]}`;
})()
"#,
        )
        .expect("large static NodeList iteration should evaluate");

    assert_eq!(result, "1100|2200|true");
}
#[test]
fn main_document_large_static_nodelist_indices_survive_isolate_gc() {
    let markup = format!(
        "<!doctype html><html><body>{}</body></html>",
        "<span class=hit></span>".repeat(1_100)
    );
    let mut vm = new_parsed_test_vm("https://example.test/", &markup);

    vm.eval("globalThis.__largeStaticNodes = document.querySelectorAll('.hit')")
        .expect("large static NodeList should be retained across turns");
    vm.collect_renderer_document_isolate_garbage()
        .expect("document isolate garbage collection should run");

    let result = vm
        .eval(
            r#"
(() => {
  let nodeTypeSum = 0;
  for (let index = 0; index < __largeStaticNodes.length; index++) {
    const node = __largeStaticNodes[index];
    if (node === undefined) return `missing:${index}`;
    nodeTypeSum += node.nodeType;
  }
  return `${__largeStaticNodes.length}|${nodeTypeSum}|${__largeStaticNodes[0] === __largeStaticNodes[0]}`;
})()
"#,
        )
        .expect("large static NodeList iteration after GC should evaluate");

    assert_eq!(result, "1100|1100|true");
}

#[test]
fn text_node_factories_preserve_unpaired_utf16() {
    let mut vm = new_storage_html_test_vm("https://text-node-factories.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const html = document.implementation.createHTMLDocument('');
  const xml = document.implementation.createDocument(null, 'root', null);
  const text = '\uD800a\uDFFF';
  return [document, html, xml].every(doc => {
    let conversions = 0;
    const node = doc.createTextNode({toString() { ++conversions; return text; }});
    return node.ownerDocument === doc && node.data === text && node.length === 3 && conversions === 1;
  }) && new Text(text).data === text && new Text().data === '' && new Text(undefined).data === '';
})()
"#,
        )
        .expect("Text factories preserve original DOMString code units");
    assert_eq!(result, "true");
}

#[test]
fn document_title_getter_walks_full_tree_and_setter_respects_head() {
    let mut vm = new_parsed_test_vm(
        "https://document-title.test/",
        "<!doctype html><html><head><title>ORIG</title></head><body></body></html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const out = [];
  out.push('initial=' + document.title);
  document.title = 'UPDATED';
  out.push('updated=' + document.title);
  // Remove <head>; per spec the setter must be a no-op when no <title> in tree
  // and no <head> exists.
  const head = document.getElementsByTagName('head')[0];
  if (head) head.parentNode.removeChild(head);
  out.push('headRemoved=' + (document.getElementsByTagName('head').length === 0));
  document.title = 'SHOULD_NOT_APPLY';
  out.push('afterHeadGone=' + document.title);
  // Append a <title> under <body>; the getter must find it (first title in tree
  // order, regardless of whether it is under <head>).
  const t = document.createElement('title');
  t.appendChild(document.createTextNode('FROM_BODY'));
  document.body.appendChild(t);
  out.push('bodyTitle=' + document.title);
  // Now the setter has an existing title element to replace; head still absent.
  document.title = 'REPLACED_BODY';
  out.push('replaced=' + document.title);
  return out.join('|');
})()
"#,
        )
        .expect("document.title spec behavior should evaluate");
    assert_eq!(
        result,
        "initial=ORIG|updated=UPDATED|headRemoved=true|afterHeadGone=|bodyTitle=FROM_BODY|replaced=REPLACED_BODY"
    );
}
#[test]
fn document_title_normalizes_html_whitespace_and_uses_svg_namespace_rules() {
    let mut vm = new_parsed_test_vm(
        "https://document-title-semantics.test/",
        "<!doctype html><html><head><title> initial  title </title></head><body></body></html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const SVG = 'http://www.w3.org/2000/svg';
  const HTML = 'http://www.w3.org/1999/xhtml';
  const out = [];

  out.push('initial=' + document.title);
  document.title = ' one\t\n  two\f\r three\u000bfour ';
  out.push('set=' + document.title);

  const htmlDoc = document.implementation.createHTMLDocument(' detached\t\n title ');
  out.push('detached=' + htmlDoc.title);
  const emptyHtmlDoc = document.implementation.createHTMLDocument('');
  out.push('emptyDetached=' + [
    emptyHtmlDoc.title,
    emptyHtmlDoc.head.firstChild.childNodes.length,
    emptyHtmlDoc.head.firstChild.firstChild.data
  ].join(','));

  const svgDoc = document.implementation.createDocument(SVG, 'svg', null);
  const oldChild = svgDoc.createElementNS(SVG, 'x-child');
  svgDoc.documentElement.appendChild(oldChild);
  svgDoc.title = ' svg\n title ';
  const svgTitle = svgDoc.documentElement.firstChild;
  out.push('svg=' + [
    svgDoc.title,
    svgTitle.namespaceURI,
    svgTitle.localName,
    svgTitle.textContent,
    svgTitle.nextSibling === oldChild
  ].join(','));

  const nestedSvgDoc = document.implementation.createDocument(SVG, 'svg', null);
  const group = nestedSvgDoc.createElementNS(SVG, 'g');
  const nestedTitle = nestedSvgDoc.createElementNS(SVG, 'title');
  nestedTitle.textContent = 'nested';
  group.appendChild(nestedTitle);
  nestedSvgDoc.documentElement.appendChild(group);
  nestedSvgDoc.title = 'direct';
  out.push('nested=' + [
    nestedSvgDoc.title,
    nestedTitle.textContent,
    nestedSvgDoc.documentElement.firstChild.localName
  ].join(','));

  const xmlDoc = document.implementation.createDocument(null, 'root', null);
  const foreignTitle = xmlDoc.createElementNS(HTML, 'title');
  foreignTitle.textContent = 'keep';
  xmlDoc.documentElement.appendChild(foreignTitle);
  xmlDoc.title = 'blocked';
  out.push('xml=' + [xmlDoc.title, foreignTitle.textContent].join(','));

  return out.join('|');
})()
"#,
        )
        .expect("Document.title namespace and normalization behavior should evaluate");
    assert_eq!(
        result,
        "initial=initial title|set=one two three\u{000b}four|detached=detached title|emptyDetached=,1,|svg=svg title,http://www.w3.org/2000/svg,title, svg\n title ,true|nested=direct,nested,title|xml=keep,keep"
    );
}
#[test]
fn detached_node_internal_slots_stay_hidden_before_and_after_live_pairing() {
    let mut vm = new_storage_test_vm("https://example.com/");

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
              const doc = new DOMParser().parseFromString(
                '<html><body><main><span id="child">x</span></main></body></html>',
                'text/html'
              );
              const node = doc.getElementById('child');
              const host = document.body || document.documentElement || document;
              const snapshot = target => ({
                ownNamesHasState: Object.getOwnPropertyNames(target).includes("__moliDetachedState"),
                ownNamesHasDelegate: Object.getOwnPropertyNames(target).includes("__moliLiveDelegate"),
                ownKeysHasState: Reflect.ownKeys(target).includes("__moliDetachedState"),
                ownKeysHasDelegate: Reflect.ownKeys(target).includes("__moliLiveDelegate"),
                hasStateSlot: "__moliDetachedState" in target,
                hasDelegateSlot: "__moliLiveDelegate" in target,
                stateType: typeof target.__moliDetachedState,
                delegateType: typeof target.__moliLiveDelegate
              });
              const before = snapshot(node);
              host.appendChild(node);
              const after = {
                ...snapshot(node),
                ownerDocumentIsLive: node.ownerDocument === document,
                hostContains: host.contains(node),
                text: node.textContent
              };
              return JSON.stringify({ before, after });
            })()
            "#,
        )
        .expect("detached node private slots should remain hidden across live pairing");

    assert_eq!(
        result,
        r#"{"before":{"ownNamesHasState":false,"ownNamesHasDelegate":false,"ownKeysHasState":false,"ownKeysHasDelegate":false,"hasStateSlot":false,"hasDelegateSlot":false,"stateType":"undefined","delegateType":"undefined"},"after":{"ownNamesHasState":false,"ownNamesHasDelegate":false,"ownKeysHasState":false,"ownKeysHasDelegate":false,"hasStateSlot":false,"hasDelegateSlot":false,"stateType":"undefined","delegateType":"undefined","ownerDocumentIsLive":true,"hostContains":true,"text":"x"}}"#
    );
}
#[test]
fn adopt_node_updates_detached_subtree_owner_document() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const sourceDocument = document.implementation.createDocument(null, "root", null);
              const root = sourceDocument.documentElement;
              const child = sourceDocument.createElement("child");
              root.appendChild(child);
              const adopted = document.adoptNode(root);
              return JSON.stringify({
                returnedSameNode: adopted === root,
                detachedFromSource: sourceDocument.documentElement === null,
                rootParent: root.parentNode,
                childPreserved: root.firstChild === child,
                rootOwnerIsLive: root.ownerDocument === document,
                childOwnerIsLive: child.ownerDocument === document
              });
            })()
            "#,
        )
        .expect("detached adoptNode ownerDocument probe should evaluate");

    assert_eq!(
        result,
        r#"{"returnedSameNode":true,"detachedFromSource":true,"rootParent":null,"childPreserved":true,"rootOwnerIsLive":true,"childOwnerIsLive":true}"#
    );
}
#[test]
fn document_import_and_adopt_reject_shadow_roots() {
    let mut vm = new_storage_test_vm("https://shadow-root-import-adopt.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const detachedDocument = document.implementation.createHTMLDocument();
              const openHost = document.createElement("div");
              const openRoot = openHost.attachShadow({ mode: "open" });
              const closedHost = document.createElement("div");
              const closedRoot = closedHost.attachShadow({ mode: "closed" });

              function exceptionName(callback) {
                try {
                  callback();
                  return "none";
                } catch (error) {
                  return `${error.name}:${error.code}`;
                }
              }

              const fragment = document.createDocumentFragment();
              fragment.appendChild(document.createElement("span"));
              const importedFragment = detachedDocument.importNode(fragment, true);

              return [
                exceptionName(() => detachedDocument.importNode(openRoot)),
                exceptionName(() => detachedDocument.importNode(closedRoot)),
                exceptionName(() => detachedDocument.adoptNode(openRoot)),
                exceptionName(() => detachedDocument.adoptNode(closedRoot)),
                exceptionName(() => document.importNode(openRoot)),
                exceptionName(() => document.adoptNode(openRoot)),
                importedFragment.nodeType,
                importedFragment.firstChild.localName
              ].join("|");
            })()
            "#,
        )
        .expect("Document importNode/adoptNode should reject ShadowRoot nodes");

    assert_eq!(
        result,
        "NotSupportedError:9|NotSupportedError:9|HierarchyRequestError:3|HierarchyRequestError:3|NotSupportedError:9|HierarchyRequestError:3|11|span"
    );
}
#[test]
fn contextual_fragment_document_element_fragment_append_runs_scripts() {
    let mut vm = new_storage_test_vm("https://contextual-fragment-document-element-scripts.test/");

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__fragmentScriptRan = false;
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const range = document.createRange();
  range.selectNodeContents(html);
  const fragment = range.createContextualFragment(
    "<script>__fragmentScriptRan = true<\/script>"
  );
  const beforeShape = Array.from(fragment.childNodes)
    .map(node => `${node.nodeName}:${node.localName}:${node.childNodes.length}`)
    .join(",");
  const beforeAppend = __fragmentScriptRan;
  body.appendChild(fragment);
  return [
    beforeAppend,
    __fragmentScriptRan,
    fragment.childNodes.length,
    beforeShape,
    body.lastChild && body.lastChild.nodeName,
    body.lastChild && body.lastChild.childNodes.length
  ].join("|");
})()
"#,
        )
        .expect("contextual fragment documentElement script should evaluate after append");

    assert_eq!(result, "false|true|0|SCRIPT:script:1|SCRIPT|1");
}
#[test]
fn sandboxed_fragment_parsers_parse_noscript_when_scripting_disabled() {
    let mut vm = new_storage_test_vm("https://sandbox-contextual-fragment-noscript.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = document.createElement("iframe");
  iframe.sandbox = "allow-same-origin";
  (document.body || document.documentElement || document).appendChild(iframe);
  const doc = iframe.contentDocument;
  iframe.contentWindow.didRunScript = false;
  const contextualHtml =
    "<script>window.didRunScript = true<\/script>" +
    "<noscript><div id=contextual-nos></div>";
  const fragment = doc.createRange().createContextualFragment(contextualHtml);
  doc.body.appendChild(fragment);

  const inner = doc.createElement("div");
  inner.innerHTML = "<noscript><div id=inner-nos></div></noscript>";
  doc.body.appendChild(inner);

  const unsafe = doc.createElement("div");
  unsafe.setHTMLUnsafe("<noscript><div id=unsafe-nos></div></noscript>");
  doc.body.appendChild(unsafe);

  return [
    iframe.contentWindow.didRunScript,
    doc.getElementById("contextual-nos") !== null,
    doc.getElementById("inner-nos") !== null,
    doc.getElementById("unsafe-nos") !== null
  ].join("|");
})()
"#,
        )
        .expect("sandboxed fragment noscript probe should evaluate");

    assert_eq!(result, "false|true|true|true");
}
#[test]
fn globally_disabled_fragment_parsers_parse_noscript_markup() {
    let mut vm = new_storage_html_test_vm("https://disabled-fragment-noscript.test/");
    vm.set_script_execution_disabled(true);

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.body || document.documentElement || document;
  const inner = document.createElement("div");
  inner.innerHTML = "<noscript><span id=inner-fallback></span></noscript>";
  root.appendChild(inner);

  const unsafe = document.createElement("div");
  unsafe.setHTMLUnsafe("<noscript><span id=unsafe-fallback></span></noscript>");
  root.appendChild(unsafe);

  return [
    document.getElementById("inner-fallback") !== null,
    document.getElementById("unsafe-fallback") !== null
  ].join("|");
})()
"#,
        )
        .expect("globally disabled fragment noscript probe should evaluate");

    assert_eq!(result, "true|true");
}
#[test]
fn document_fragment_script_start_revalidates_after_an_earlier_script_mutates_the_batch() {
    let mut vm = new_storage_html_test_vm("https://document-fragment-script-revalidation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__documentFragmentRevalidation = [];
  const fragment = document.createDocumentFragment();
  const first = document.createElement('script');
  first.textContent = `
    __documentFragmentRevalidation.push('first');
    document.getElementById('later-script').remove();
  `;
  const later = document.createElement('script');
  later.id = 'later-script';
  later.textContent = "__documentFragmentRevalidation.push('stale-later')";
  fragment.append(first, later);
  (document.body || document.documentElement || document).appendChild(fragment);
  return __documentFragmentRevalidation.join('|');
})()
"#,
        )
        .expect("an earlier fragment script should invalidate a later start candidate");

    assert_eq!(result, "first");
}

#[test]
fn string_tree_mutations_keep_code_units_and_document_ownership() {
    let mut vm = new_storage_html_test_vm("https://inserted-text-units.test/");
    let result = vm.eval(r##"
        (() => {
            for (const doc of [document, document.implementation.createHTMLDocument('')]) {
                const parent = doc.createElement('div');
                const marker = doc.createElement('i');
                const high = 'a\ud800', low = '\udfffz';
                let reads = 0;
                parent.append({toString() { ++reads; return high; }}, marker, low);
                if (reads !== 1 || parent.firstChild.data !== high || parent.lastChild.data !== low)
                    return 'append';
                marker.before(low);
                marker.after(high);
                if (marker.previousSibling.data !== low || marker.nextSibling.data !== high)
                    return 'siblings';
                marker.replaceWith(high, low);
                parent.prepend(low);
                if (parent.firstChild.data !== low || parent.childNodes[3].data !== high ||
                    parent.childNodes[4].data !== low) return 'replacement';
                for (const n of parent.childNodes) {
                    if (n.ownerDocument !== doc || n.nodeType !== 3) return 'owner';
                }
                const sentinel = {};
                try { parent.replaceChildren(high, {toString() { throw sentinel; }}); return 'no error'; }
                catch (e) { if (e !== sentinel) return 'conversion exception'; }
                if (parent.childNodes.length !== 7) return 'failed conversion';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn large_table_span_attributes_saturate_before_applying_element_limits() {
    let mut vm = new_storage_html_test_vm("https://table-span-overflow.test/");
    let result = vm.eval(r##"
        (() => {
            for (const [tag, prop, max] of [['col','span',1000],['colgroup','span',1000],['td','colSpan',1000],['th','rowSpan',65534]]) {
              const node = document.createElement(tag);
              for (const [raw, expected] of [['2147483648',max], [' +9999999999999999999999px',max], ['-7',1], ['-0',prop === 'rowSpan' ? 0 : 1], [' +23x',23]]) {
                node.setAttribute(prop,raw);
                if (node[prop] !== expected || node.getAttribute(prop) !== raw) return tag + raw;
              }
              if (prop === 'span') {
                node.span = -1;
                if (node.getAttribute('span') !== '1') return 'default';
                node.span = 2 ** 32 + 4;
                if (node.span !== 4) return 'wrap';
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
