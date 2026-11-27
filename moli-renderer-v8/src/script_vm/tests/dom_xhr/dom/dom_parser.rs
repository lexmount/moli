use super::*;

#[test]
fn doctype_identifiers_survive_clone_import_and_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://doctype-identifiers-survive-clone-import.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const original = document.implementation.createDocumentType('root', 'p"😀', "s'🌿");
  const target = document.implementation.createDocument(null, 'other');
  const copy = original.cloneNode(true);
  const imported = target.importNode(original, false);
  const adopted = target.adoptNode(copy);
  if (copy !== adopted || original === imported || original.ownerDocument !== document) return 'source';
  for (const node of [adopted, imported]) {
    if (node.ownerDocument !== target || node.name !== 'root' || node.nodeName !== 'root' ||
        node.publicId !== 'p"😀' || node.systemId !== "s'🌿") return 'fields';
  }
  return 'ok';
})()
"#,
        )
        .expect("keep DocumentType identifiers across native copies");
    assert_eq!(result, "ok");
}

#[test]
fn dom_parser_builds_large_documents_without_importing_nodes() {
    let mut vm = new_parsed_test_vm("https://dom-parser.test/page", "<!doctype html><body>");
    let access = crate::dom::native::serialization_probe::DomAccessScope::begin();
    let result = vm
        .eval(
            r#"
(() => {
  const parser = new DOMParser();
  for (const mime of ['text/html', 'application/xml']) {
    const doc = parser.parseFromString('<root>' + '<i>v</i>'.repeat(1024) + '</root>', mime);
    const root = doc.querySelector('root');
    if (mime === 'text/html' && doc.compatMode !== 'BackCompat') return 'HTML quirks mode';
    if (document.compatMode !== 'CSS1Compat') return 'page quirks mode';
    if (root.childNodes.length !== 1024 || root.lastChild.textContent !== 'v' ||
        root.lastChild.ownerDocument !== doc || doc.defaultView !== null) return mime;
  }
  return 'ok';
})()
"#,
        )
        .expect("parse inert documents");
    assert_eq!(result, "ok");
    assert_eq!(access.finish().imported_nodes, 0);
}

#[test]
fn dom_parser_keeps_xml_errors_local_and_preserves_doctype_recovery() {
    let mut vm = new_parsed_test_vm("https://dom-parser.test/page", "<!doctype html><body>");
    vm.document_runtime
        .dom_host_mut()
        .push_parse_error("live page".into());
    let errors = vm.document_runtime.dom_host().dom().parse_errors().to_vec();
    let result = vm
        .eval(
            r#"
(() => {
  const parser = new DOMParser();
  const xml = source => parser.parseFromString(source, 'application/xml');
  const partial = xml('<root><bad></root>');
  const invalid = xml('<!DOCTYPE root PUBLIC "pub"><root/>');
  for (const doc of [partial, invalid]) {
    const error = doc.documentElement;
    if (error.localName !== 'parsererror' || error.ownerDocument !== doc ||
        error.namespaceURI !== 'http://www.mozilla.org/newlayout/xml/parsererror.xml' ||
        doc.childNodes.length !== 1 || doc.doctype || doc.querySelector('bad'))
      return 'error document';
  }
  const subset = xml('<!DOCTYPE root [<!ENTITY value "decoded">]><root>&value;</root>');
  if (subset.querySelector('parsererror') || subset.documentElement.localName !== 'root' ||
      subset.documentElement.textContent !== 'decoded' || subset.doctype.ownerDocument !== subset)
    return 'entity expansion';
  const valid = xml('<!DOCTYPE root PUBLIC "pub" "sys"><root/>');
  if (valid.querySelector('parsererror') || valid.doctype.publicId !== 'pub' ||
      valid.doctype.systemId !== 'sys' || valid.doctype.ownerDocument !== valid) return 'doctype';
  return 'ok';
})()
"#,
        )
        .expect("parse inert documents");
    assert_eq!(result, "ok");
    assert_eq!(vm.document_runtime.dom_host().dom().parse_errors(), errors);
}

#[test]
fn dom_parser_applies_insertion_steps_to_completed_trees() {
    let mut vm = new_parsed_test_vm("https://dom-parser.test/page", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<details name="g" open></details><details name="g" open></details><audio src="clip.mp3"></audio>',
    'text/html');
  const group = doc.querySelectorAll('details');
  const audio = doc.querySelector('audio');
  return [group[0].open, group[1].open, audio.src, audio.currentSrc].join('|');
})()
"#,
        )
        .expect("finish inert details groups and media");
    assert_eq!(result, "true|false|https://dom-parser.test/clip.mp3|");
}

#[test]
fn dom_parser_finishes_styles_and_keeps_parsed_scripts_inert_after_adoption() {
    let mut vm = new_parsed_test_vm("https://dom-parser.test/page", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const parser = new DOMParser();
  window.runs = 0;
  for (const mime of ['text/html', 'application/xhtml+xml']) {
    const before = window.runs;
    const doc = parser.parseFromString(
      '<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><head>' +
      '<style>p { color: red }</style></head><body><p style="color:blue">example</p>' +
      '<script>window.runs++</script><template><i></i></template></body></html>', mime);
    const script = doc.querySelector('script');
    const style = doc.querySelector('style');
    if (script.async || script.ownerDocument !== doc || window.runs !== before) return 'inert ' + mime;
    if (doc.styleSheets.length !== 1 || style.sheet?.ownerNode !== style ||
        style.sheet.cssRules.length !== 1 || doc.querySelector('p').style.color !== 'blue')
      return 'style ' + mime;
    if (doc.querySelector('template').content.firstChild.ownerDocument === doc) return 'template';
    document.body.append(script);
    script.remove();
    document.body.append(script);
    if (window.runs !== before) return 'adopted ' + mime;
    const fresh = document.createElement('script');
    fresh.textContent = script.textContent;
    document.body.append(fresh);
    if (window.runs !== before + 1) return 'fresh ' + mime;
  }
  return 'ok';
})()
"#,
        )
        .expect("parse inert documents");
    assert_eq!(result, "ok");
}

#[test]
fn dom_parser_parse_from_string_parses_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://dom-parser-webidl-args.test/");

    let result = vm
        .eval(
            r#"
(() => {
  function probe(callback) {
    try {
      const value = callback();
      return value && value.documentElement
        ? value.documentElement.tagName
        : String(value);
    } catch (error) {
      return 'throw:' + error.name;
    }
  }
  const parser = new DOMParser();
  const sourceObject = {
    toString() {
      return '<html><body><section id="from-object"></section></body></html>';
    }
  };
  return JSON.stringify({
    html: parser.parseFromString('<html><body><p></p></body></html>', 'text/html').documentElement.tagName,
    xml: parser.parseFromString('<root></root>', 'application/xml').documentElement.tagName,
    objectSource: parser.parseFromString(sourceObject, 'text/html').getElementById('from-object').tagName,
    nullSource: parser.parseFromString(null, 'text/html').body.textContent,
    missingSource: probe(() => parser.parseFromString()),
    missingType: probe(() => parser.parseFromString('<root></root>')),
    invalidType: probe(() => parser.parseFromString('<root></root>', 'TEXT/html')),
    symbolSource: probe(() => parser.parseFromString(Symbol(), 'text/html')),
    symbolType: probe(() => parser.parseFromString('<root></root>', Symbol())),
    throwingSource: probe(() => parser.parseFromString({
      toString() { throw new Error('source failed'); }
    }, 'text/html'))
  });
})()
"#,
        )
        .expect("DOMParser.parseFromString WebIDL argument probe should run");

    assert_eq!(
        result,
        r#"{"html":"HTML","xml":"root","objectSource":"SECTION","nullSource":"null","missingSource":"throw:TypeError","missingType":"throw:TypeError","invalidType":"throw:TypeError","symbolSource":"throw:TypeError","symbolType":"throw:TypeError","throwingSource":"throw:Error"}"#
    );
}

#[test]
fn dom_parser_prototype_parse_from_string_is_declared_operation() {
    let mut vm = new_storage_test_vm("https://dom-parser-prototype-methods.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parser = new DOMParser();
  const descriptor = Object.getOwnPropertyDescriptor(DOMParser.prototype, 'parseFromString');
  const html = parser.parseFromString(
    '<html><body><main id="root"></main></body></html>',
    'text/html'
  );
  const xml = DOMParser.prototype.parseFromString.call(
    parser,
    '<root><child /></root>',
    'application/xml'
  );
  return JSON.stringify({
    descriptor: [
      typeof descriptor?.value,
      descriptor?.value?.name,
      descriptor?.value?.length,
      descriptor?.enumerable,
      descriptor?.writable,
      descriptor?.configurable
    ].join(':'),
    own: Object.hasOwn(parser, 'parseFromString'),
    enumerable: Object.keys(DOMParser.prototype).join(','),
    behavior: [
      html.getElementById('root').tagName,
      xml.documentElement.tagName,
      parser instanceof DOMParser
    ].join(':')
  });
})()
"#,
        )
        .expect("DOMParser prototype method descriptor probe should run");

    assert_eq!(
        result,
        r#"{"descriptor":"function:parseFromString:2:true:true:true","own":false,"enumerable":"parseFromString","behavior":"MAIN:root:true"}"#
    );
}

#[test]
fn xml_fragment_sinks_decode_entities_and_propagate_conversion_errors() {
    let mut vm = new_parsed_test_vm(
        "https://xml-fragments.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../../tests/fixtures/xml-fragment-text.js"
        ))
        .expect("XML fragment matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "252");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn dom_parser_uses_its_constructor_realm_associated_document() {
    let mut vm = new_storage_test_vm("https://dom-parser-realm.test/top.html");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  child.history.replaceState(null, '', 'about:blank#child-v1');

  const topParser = new DOMParser();
  const childParser = new child.DOMParser();
  const childParserWithTopNewTarget = Reflect.construct(
    child.DOMParser,
    [],
    DOMParser
  );
  const topParserWithChildNewTarget = Reflect.construct(
    DOMParser,
    [],
    child.DOMParser
  );
  const parseUrl = parser =>
    DOMParser.prototype.parseFromString.call(
      parser,
      '<html></html>',
      'text/html'
    ).URL;
  const beforeSameDocumentUpdate = parseUrl(childParser);
  child.history.replaceState(null, '', 'about:blank#child-v2');

  let invalidReceiver;
  try {
    DOMParser.prototype.parseFromString.call({}, '<html></html>', 'text/html');
    invalidReceiver = 'no-throw';
  } catch (error) {
    invalidReceiver = error.name;
  }

  return JSON.stringify({
    top: parseUrl(topParser),
    child: parseUrl(childParser),
    childWithTopNewTarget: parseUrl(childParserWithTopNewTarget),
    topWithChildNewTarget: child.DOMParser.prototype.parseFromString.call(
      topParserWithChildNewTarget,
      '<html></html>',
      'text/html'
    ).URL,
    beforeSameDocumentUpdate,
    invalidReceiver
  });
})()
"#,
        )
        .expect("DOMParser relevant realm probe should evaluate");

    assert_eq!(
        result,
        r#"{"top":"https://dom-parser-realm.test/top.html","child":"about:blank#child-v2","childWithTopNewTarget":"about:blank#child-v2","topWithChildNewTarget":"https://dom-parser-realm.test/top.html","beforeSameDocumentUpdate":"about:blank#child-v1","invalidReceiver":"TypeError"}"#
    );
}

#[test]
fn dom_parser_non_object_new_target_prototype_uses_new_target_realm_object_prototype() {
    let mut vm = new_storage_test_vm("https://dom-parser-new-target.test/top.html");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  child.history.replaceState(null, '', 'about:blank#child');

  const TopBad = new Function();
  TopBad.prototype = 7;
  const ChildBad = new child.Function();
  ChildBad.prototype = 7;

  const BoundChild = Function.prototype.bind.call(new child.Function());
  BoundChild.prototype = 7;
  const BoundTop = child.Function.prototype.bind.call(new Function());
  BoundTop.prototype = 7;

  const ProxyChild = new Proxy(new child.Function(), {});
  ProxyChild.prototype = 7;
  const ProxyTop = new child.Proxy(new Function(), {});
  ProxyTop.prototype = 7;

  const BoundProxyChild = Function.prototype.bind.call(ProxyChild);
  BoundProxyChild.prototype = 7;
  const BoundProxyTop = child.Function.prototype.bind.call(ProxyTop);
  BoundProxyTop.prototype = 7;
  let boundGetterCount = 0;
  const GetterBoundProxyChild = new Proxy(BoundProxyChild, {
    get(target, property, receiver) {
      if (property === 'prototype') {
        boundGetterCount += 1;
        return 7;
      }
      return Reflect.get(target, property, receiver);
    }
  });

  let getterCount = 0;
  const GetterProxyChild = new Proxy(new child.Function(), {
    get(target, property, receiver) {
      if (property === 'prototype') {
        getterCount += 1;
        return 7;
      }
      return Reflect.get(target, property, receiver);
    }
  });

  const parseUrl = parser =>
    DOMParser.prototype.parseFromString.call(
      parser,
      '<html></html>',
      'text/html'
    ).URL;
  const check = (parser, expectedPrototype, expectedUrl) => [
    Object.getPrototypeOf(parser) === expectedPrototype,
    parseUrl(parser) === expectedUrl
  ];
  const topUrl = location.href;
  const childUrl = child.location.href;

  return JSON.stringify({
    directTop: check(
      Reflect.construct(child.DOMParser, [], TopBad),
      Object.prototype,
      childUrl
    ),
    directChild: check(
      Reflect.construct(DOMParser, [], ChildBad),
      child.Object.prototype,
      topUrl
    ),
    boundChild: check(
      Reflect.construct(DOMParser, [], BoundChild),
      child.Object.prototype,
      topUrl
    ),
    boundTop: check(
      Reflect.construct(child.DOMParser, [], BoundTop),
      Object.prototype,
      childUrl
    ),
    proxyChild: check(
      Reflect.construct(DOMParser, [], ProxyChild),
      child.Object.prototype,
      topUrl
    ),
    proxyTop: check(
      Reflect.construct(child.DOMParser, [], ProxyTop),
      Object.prototype,
      childUrl
    ),
    getterProxyChild: check(
      Reflect.construct(DOMParser, [], GetterProxyChild),
      child.Object.prototype,
      topUrl
    ),
    boundProxyChild: check(
      Reflect.construct(DOMParser, [], BoundProxyChild),
      child.Object.prototype,
      topUrl
    ),
    boundProxyTop: check(
      Reflect.construct(child.DOMParser, [], BoundProxyTop),
      Object.prototype,
      childUrl
    ),
    getterBoundProxyChild: check(
      Reflect.construct(DOMParser, [], GetterBoundProxyChild),
      child.Object.prototype,
      topUrl
    ),
    getterCount,
    boundGetterCount
  });
})()
"#,
        )
        .expect("DOMParser NewTarget realm prototype fallback probe should evaluate");

    assert_eq!(
        result,
        r#"{"directTop":[true,true],"directChild":[true,true],"boundChild":[true,true],"boundTop":[true,true],"proxyChild":[true,true],"proxyTop":[true,true],"getterProxyChild":[true,true],"boundProxyChild":[true,true],"boundProxyTop":[true,true],"getterBoundProxyChild":[true,true],"getterCount":1,"boundGetterCount":1}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn dom_parser_retained_across_child_navigation_uses_original_document() {
    const HOST: &str = "dom-parser-retained.test";

    let server = StaticHttpServer::spawn(2).await;
    let top_url = server.url_for_host(HOST, "/top.html");
    let loader = static_http_loader([server.resolve_entry(HOST)]);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(top_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  globalThis.__domParserRetainedLoadCount = 0;
  frame.onload = () => { globalThis.__domParserRetainedLoadCount += 1; };
  frame.src = '/child.html?1';
  (document.body || document.documentElement || document).appendChild(frame);
  globalThis.__domParserRetainedFrame = frame;
})()
"#,
    )
    .expect("retained DOMParser initial navigation should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__domParserRetainedLoadCount)",
        "1",
        "initial same-origin DOMParser child should load",
    )
    .await;

    vm.eval(
        r#"
(() => {
  const frame = globalThis.__domParserRetainedFrame;
  const child = frame.contentWindow;
  const parser = new child.DOMParser();
  globalThis.__domParserRetainedParser = parser;
  globalThis.__domParserRetainedMethod = child.DOMParser.prototype.parseFromString;
  globalThis.__domParserRetainedBoundMethod = parser.parseFromString.bind(parser);
  globalThis.__domParserRetainedUrlBeforeNavigation = child.document.URL;
  frame.src = '/child.html?2';
})()
"#,
    )
    .expect("retained DOMParser navigation setup should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__domParserRetainedLoadCount)",
        "2",
        "replacement same-origin DOMParser child should load",
    )
    .await;

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return callback();
    } catch (error) {
      return `error:${error.name}:${error.message}`;
    }
  };
  const parser = globalThis.__domParserRetainedParser;
  const source = '<html></html>';
  const oldUrl = globalThis.__domParserRetainedUrlBeforeNavigation;
  return JSON.stringify({
    property: probe(() => typeof parser.parseFromString),
    topCallUsesOldUrl: probe(() => DOMParser.prototype.parseFromString.call(parser, source, 'text/html').URL === oldUrl),
    savedCallUsesOldUrl: probe(() => __domParserRetainedMethod.call(parser, source, 'text/html').URL === oldUrl),
    boundCallUsesOldUrl: probe(() => __domParserRetainedBoundMethod(source, 'text/html').URL === oldUrl),
    usesReplacementPrototype: probe(() => Object.getPrototypeOf(parser) === DOMParser.prototype)
  });
})()
"#,
        )
        .expect("retained DOMParser probe should evaluate");

    assert_eq!(
        result,
        r#"{"property":"function","topCallUsesOldUrl":true,"savedCallUsesOldUrl":true,"boundCallUsesOldUrl":true,"usesReplacementPrototype":false}"#
    );
    assert_eq!(
        server.finish_targets().await,
        vec!["/child.html?1", "/child.html?2"]
    );
}

#[test]
fn dom_parser_xml_text_content_excludes_processing_instruction_descendants() {
    let mut vm = new_storage_test_vm("https://dom-parser-xml-text-content.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    "<root><?start name=p?>Unchanged<!--ignored--><![CDATA[ kept ]]></root>",
    "application/xml"
  );
  const root = doc.documentElement;
  return JSON.stringify({
    rootText: root.textContent,
    piText: root.firstChild.textContent,
    commentText: root.childNodes[2].textContent
  });
})()
"#,
        )
        .expect("DOMParser XML textContent processing instruction probe should run");

    assert_eq!(
        result,
        r#"{"rootText":"Unchanged kept ","piText":"name=p","commentText":"ignored"}"#
    );
}

#[test]
fn parsed_html_document_scripts_keep_preparation_state_after_transfer() {
    let mut vm = new_storage_html_test_vm("https://parsed-html-scripts.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const markup = '<script>window.ran.push("parsed")</script>'
    + '<script id="empty"></script>'
    + '<script id="data" type="application/json">window.ran.push("data")</script>'
    + '<template><script>window.ran.push("template")</script></template>';
  const results = [];
  for (const parse of [
    () => new DOMParser().parseFromString('<body>' + markup, 'text/html'),
    () => Document.parseHTMLUnsafe('<body>' + markup),
  ]) {
    for (const useImport of [false, true]) {
      window.ran = [];
      const parsed = parse();
      parsed.getElementById('data').type = 'text/javascript';
      const body = useImport ? document.importNode(parsed.body, true) : parsed.body;
      document.body.append(body);
      body.querySelector('#empty').textContent = 'window.ran.push("empty")';
      body.append(body.querySelector('template').content.cloneNode(true));
      body.remove();
      results.push(window.ran.join(','));
    }
  }
  return results.join('|');
})()
"#,
        )
        .expect("parsed HTML document script state probe should run");

    assert_eq!(
        result,
        "data,empty,template|data,empty,template|data,empty,template|data,empty,template"
    );
}

#[test]
fn dom_parser_xml_scripts_stay_inert_after_transfer() {
    let mut vm = new_storage_html_test_vm("https://parsed-xml-scripts.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = '<svg xmlns="http://www.w3.org/2000/svg" '
    + 'xmlns:s="http://www.w3.org/2000/svg" xmlns:h="http://www.w3.org/1999/xhtml">'
    + '<s:script>window.ran.push("svg")</s:script><h:script id="empty"/></svg>';
  window.ran = [];
  for (const useImport of [false, true]) {
    const root = new DOMParser().parseFromString(source, 'application/xml').documentElement;
    const svg = useImport ? document.importNode(root, true) : root;
    document.body.append(svg);
    svg.querySelector('#empty').textContent = 'window.ran.push("xml")';
    svg.remove();
  }
  return JSON.stringify(window.ran);
})()
"#,
        )
        .expect("DOMParser XML script state probe should run");

    assert_eq!(result, "[]");
}

#[test]
fn dom_parser_inner_html_supports_html_sanitizer_roundtrip_path() {
    let mut vm = new_storage_test_vm("https://dom-parser-sanitizer-path.test/");

    let result = vm
        .eval(
            r#"
(() => {
  function sanitizeLikePage(html) {
    const doc = new DOMParser().parseFromString(html, 'text/html');
    return doc.body.innerHTML;
  }
  return [
    sanitizeLikePage('Plain title'),
    sanitizeLikePage('<p>A</p><p><strong>B</strong></p>'),
    sanitizeLikePage('<img src="x.png" img_width="10"><p>caption</p>'),
  ].join('|');
})()
"#,
        )
        .expect("dom parser body.innerHTML should support sanitizer roundtrips");

    assert_eq!(
        result,
        "Plain title|<p>A</p><p><strong>B</strong></p>|<img src=\"x.png\" img_width=\"10\"><p>caption</p>"
    );
}

#[test]
fn dom_parser_body_and_elements_expose_class_list_for_sanitizer_walks() {
    let mut vm = new_storage_test_vm("https://dom-parser-class-list.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body class="article-body"><pre class="highlight language-js">const x = 1;</pre></body></html>',
    'text/html'
  );
  const body = doc.body;
  const pre = body.querySelector('pre');
  return JSON.stringify({
    bodyTag: Object.prototype.toString.call(body.classList),
    bodyContains: body.classList.contains('article-body'),
    preContainsHighlight: pre.classList.contains('highlight'),
    preContainsLanguage: pre.classList.contains('language-js'),
    stable: body.classList === body.classList,
    preStable: pre.classList === pre.classList,
    item0: pre.classList.item(0),
    item1: pre.classList.item(1),
    length: pre.classList.length
  });
})()
"#,
        )
        .expect("DOMParser detached body.classList should stay available for sanitizer walks");

    assert_eq!(
        result,
        r#"{"bodyTag":"[object DOMTokenList]","bodyContains":true,"preContainsHighlight":true,"preContainsLanguage":true,"stable":true,"preStable":true,"item0":"highlight","item1":"language-js","length":2}"#
    );
}

#[test]
fn dom_parser_elements_expose_dataset_has_attribute_and_element_traversal() {
    let mut vm = new_storage_test_vm("https://dom-parser-dataset.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body data-root="article">' +
      'text<!--gap-->' +
      '<pre id="code" data-eeimg="1" data-tex="inline"></pre>' +
      '<figure id="target"></figure>' +
      '<span id="tail"></span>' +
    '</body></html>',
    'text/html'
  );
  const body = doc.body;
  const pre = doc.getElementById('code');
  const figure = doc.getElementById('target');
  const dataset = pre.dataset;
  dataset.imageSrc = 'https://img.test/a.png';
  dataset.imageStatus = 'ready';
  return JSON.stringify({
    bodyHasRoot: body.hasAttribute('data-root'),
    bodyMissing: body.hasAttribute('data-missing'),
    datasetTag: Object.prototype.toString.call(dataset),
    stable: dataset === pre.dataset,
    eeimg: dataset.eeimg,
    tex: dataset.tex,
    imageSrc: dataset.imageSrc,
    attrImageSrc: pre.getAttribute('data-image-src'),
    keys: Object.keys(dataset).sort(),
    firstElementChild: body.firstElementChild && body.firstElementChild.id,
    lastElementChild: body.lastElementChild && body.lastElementChild.id,
    childElementCount: body.childElementCount,
    preNext: pre.nextElementSibling && pre.nextElementSibling.id,
    figurePrev: figure.previousElementSibling && figure.previousElementSibling.id,
    tailPrev: doc.getElementById('tail').previousElementSibling && doc.getElementById('tail').previousElementSibling.id
  });
})()
"#,
        )
        .expect("DOMParser detached elements should expose dataset and element traversal");

    assert_eq!(
        result,
        r#"{"bodyHasRoot":true,"bodyMissing":false,"datasetTag":"[object DOMStringMap]","stable":true,"eeimg":"1","tex":"inline","imageSrc":"https://img.test/a.png","attrImageSrc":"https://img.test/a.png","keys":["eeimg","imageSrc","imageStatus","tex"],"firstElementChild":"code","lastElementChild":"tail","childElementCount":3,"preNext":"target","figurePrev":"code","tailPrev":"target"}"#
    );
}

#[test]
fn child_shadow_root_legacy_wpt_attributes_and_methods() {
    let mut vm = new_storage_test_vm("https://child-shadow-root-legacy-wpt.test/");

    let result = eval_with_layout_publications(
        &mut vm,
        r#"
(function* () {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const doc = frame.contentWindow.document;
  const host = doc.createElement('div');
  doc.body.appendChild(host);
  const shadow = host.attachShadow({ mode: 'open' });
  const input = doc.createElement('input');
  shadow.appendChild(input);
  input.focus();
  const activeTag = shadow.activeElement && shadow.activeElement.tagName;

  const span = doc.createElement('span');
  span.innerHTML = 'Some text';
  shadow.appendChild(span);
  const innerBefore = shadow.innerHTML.toLowerCase();
  shadow.innerHTML = '<input type="text" id="inputId"><div id="divId">new text</div>';
  const innerAfter = shadow.innerHTML.toLowerCase();

  const styleHost = doc.createElement('div');
  doc.body.appendChild(styleHost);
  const styleRoot = styleHost.attachShadow({ mode: 'open' });
  const emptyStyleLength = styleRoot.styleSheets.length;
  styleRoot.appendChild(doc.createElement('style'));
  const styleLength = styleRoot.styleSheets.length;

  const selectionHost = doc.createElement('div');
  doc.body.appendChild(selectionHost);
  const selectionRoot = selectionHost.attachShadow({ mode: 'open' });
  const selected = doc.createElement('span');
  selected.innerHTML = 'Some text';
  selectionRoot.appendChild(selected);
  const range = doc.createRange();
  range.setStart(selected.firstChild, 0);
  range.setEnd(selected.firstChild, 3);
  const selection = selectionRoot.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
yield; // Publish this scene before reading its geometry.
  const selectedText = selectionRoot.getSelection().toString();

  let cloneError = '';
  try {
    selectionRoot.cloneNode();
  } catch (error) {
    cloneError = error.name + ':' + error.code;
  }

  return [
    activeTag,
    innerBefore,
    innerAfter,
    shadow.querySelector('#inputId') && shadow.querySelector('#inputId').id,
    emptyStyleLength,
    styleLength,
    selectedText,
    cloneError
  ].join('|');
})()
"#,
    )
    .expect("child ShadowRoot legacy WPT surface should evaluate");

    assert_eq!(
        result,
        "INPUT|<input><span>some text</span>|<input type=\"text\" id=\"inputid\"><div id=\"divid\">new text</div>|inputId|0|1|Som|NotSupportedError:9"
    );
}

#[test]
fn child_document_factories_allocate_results_in_document_realm() {
    let mut vm = new_storage_test_vm("https://child-document-factory-realm.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const child = frame.contentWindow;
  const doc = child.document;
  const ChildObject = child.Object;
  child.Object = Object;
  const range = doc.createRange();
  const values = {
    attribute: doc.createAttribute('data-value'),
    namespacedAttribute: doc.createAttributeNS(null, 'data-value'),
    event: doc.createEvent('Event'),
    range,
    borrowedRange: Document.prototype.createRange.call(doc),
    borrowedEvent: Document.prototype.createEvent.call(doc, 'Event'),
    borrowedAttribute: Document.prototype.createAttribute.call(doc, 'data-borrowed'),
    clonedRange: range.cloneRange(),
    nodeIterator: doc.createNodeIterator(doc),
    treeWalker: doc.createTreeWalker(doc),
    borrowedNamespacedAttribute: Document.prototype.createAttributeNS.call(doc, null, 'data-ns'),
    borrowedNodeIterator: Document.prototype.createNodeIterator.call(doc, doc),
    borrowedTreeWalker: Document.prototype.createTreeWalker.call(doc, doc),
  };
  return Object.entries(values)
    .filter(([, value]) => !(value instanceof ChildObject) || value instanceof Object)
    .map(([name]) => name)
    .join(',');
})()
"#,
        )
        .expect("child document factory realm probe should evaluate");

    assert_eq!(result, "");
}

#[test]
fn document_point_queries_skip_dynamic_inert_flat_tree_subtrees() {
    let mut vm = new_parsed_test_vm(
        "https://document-point-query-inert.test/",
        r#"<!doctype html><style>
html, body { margin: 0; }
#under, #container, #target { position: absolute; inset: 0; width: 100px; height: 100px; }
#under { background: red; }
#container { background: blue; }
#target { background: green; }
</style>
<div id="under"></div><div id="container"><div id="target"></div></div>"#,
    );

    vm.publish_layout_for_test().unwrap();
    let result = vm
        .eval(
            r#"
(() => {
  const container = document.getElementById('container');
  const target = document.getElementById('target');
  const top = () => document.elementFromPoint(1, 1);
  const list = () => document.elementsFromPoint(1, 1)
    .map(element => element.id || element.localName)
    .join(',');
  const values = [top() === target];

  container.inert = true;
  values.push(top()?.id, list());
  container.inert = false;
  values.push(top() === target);

  return values.join('|');
})()
"#,
        )
        .expect("dynamic inert point-query probe should evaluate");
    assert_eq!(result, "true|under|under,html|true");

    vm.eval(
        r#"
  globalThis.svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('style', 'position:fixed;inset:0;width:100px;height:100px');
  const rect = document.createElementNS(svg.namespaceURI, 'rect');
  rect.setAttribute('width', '100');
  rect.setAttribute('height', '100');
  svg.appendChild(rect);
  document.body.appendChild(svg);
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    let result = vm
        .eval(
            r#"(() => {
  const top = () => document.elementFromPoint(1, 1);
  const target = document.getElementById('target');
  const values = [];
  const svgHit = top();
  svg.setAttribute('inert', '');
  values.push(top() === svgHit);

  const inertHtmlAncestor = document.createElement('div');
  inertHtmlAncestor.inert = true;
  inertHtmlAncestor.appendChild(svg);
  document.body.appendChild(inertHtmlAncestor);
  values.push(top() === target);
  return values.join('|');
})()
"#,
        )
        .expect("dynamic inert point-query probe should evaluate");

    assert_eq!(result, "true|true");
}

#[test]
fn shadow_point_queries_hit_text_slotted_into_a_modal_dialog() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-modal-point-query.test/",
        r#"<!doctype html><div id="host">MMMM</div>"#,
    );
    vm.eval(
        r#"
const host = document.getElementById('host');
const shadow = host.attachShadow({mode: 'open'});
shadow.innerHTML = `
  <style>dialog { inset: 30px auto auto 30px; margin: 0; border: 0; padding: 8px; font: 36px monospace; }</style>
  <dialog id="modal"><slot style="display: contents"></slot></dialog>`;
shadow.querySelector('dialog').showModal();
"#,
    )
    .expect("modal dialog should open");
    publish_layout_for_test(&mut vm);

    let result = vm
        .eval(
            r#"
const range = document.createRange();
range.selectNodeContents(host.firstChild);
const rect = range.getBoundingClientRect();
const x = rect.x + rect.width / 2, y = rect.y + rect.height / 2;
JSON.stringify([
  shadow.elementFromPoint(x, y)?.id,
  shadow.elementsFromPoint(x, y).map(element => element.id || element.localName)
]);
"#,
        )
        .expect("slotted text point queries should evaluate");

    assert_eq!(result, r#"["host",["modal","html"]]"#);
}

#[test]
fn xml_parsing_separates_document_and_element_namespaces() {
    let mut vm = new_parsed_test_vm("https://dom.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const xml = new DOMParser().parseFromString(
    '<root xmlns="u"><child xmlns="v"/><child/></root>', 'application/xml');
  const root = xml.documentElement;
  return [xml.contentType, root.namespaceURI, root.firstChild.namespaceURI,
          root.lastChild.namespaceURI, xml.getElementsByTagNameNS(null, 'child').length].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "application/xml|u|v|u|0");
}

#[test]
fn xml_fatal_error_stops_later_siblings_without_poisoning_the_parser() {
    let mut vm = new_parsed_test_vm("https://xml.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const parser = new DOMParser();
  const failed = parser.parseFromString('<r><x></r><later/>', 'application/xml');
  const next = parser.parseFromString('<fresh/>', 'application/xml');
  return [failed.getElementsByTagName('parsererror').length,
          failed.getElementsByTagName('later').length, next.documentElement.nodeName].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "1|0|fresh");
}

#[test]
fn xml_serializer_preserves_prefixed_attributes_on_the_default_namespace() {
    let mut vm = new_parsed_test_vm("https://xml.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.createElementNS('urn:root', 'root');
  root.setAttributeNS('urn:attr', 'p:id', 'v');
  root.setAttribute('id', 'plain');
  const source = new XMLSerializer().serializeToString(root);
  const copy = new DOMParser().parseFromString(source, 'application/xml').documentElement;
  return [copy.namespaceURI, copy.lookupNamespaceURI('p'),
          copy.getAttributeNS('urn:attr', 'id'), copy.getAttributeNS(null, 'id')].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "urn:root|urn:attr|v|plain");
}

#[test]
fn xml_parsing_retains_cdata_comments_and_processing_instructions() {
    let mut vm = new_parsed_test_vm("https://xml.test/", "<!doctype html><body>");
    let result = vm.eval(
        r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<?head ok?><r>a<![CDATA[<b>]]><!--x--><?inside yes?>c</r>', 'application/xml');
  const kinds = node => Array.from(node.childNodes, child => child.nodeType);
  const root = doc.documentElement;
  const instruction = root.childNodes[3];
  return [kinds(doc), kinds(root), root.textContent, instruction.target, instruction.data].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "7,1|3,4,8,7,3|a<b>c|inside|yes");
}

#[test]
fn adopted_noscript_fragment_contexts_use_their_current_document() {
    let mut vm = new_parsed_test_vm("https://parser.test/", "<!doctype html><body>");
    let result = vm.eval(
        r#"
(() => {
  const inactive = new DOMParser().parseFromString('<body></body>', 'text/html');
  const container = document.createElement('div');
  const populate = doc => {
    doc.adoptNode(container);
    container.innerHTML = '<noscript><b>text</b></noscript>';
    return container.firstChild.firstChild;
  };
  const live = populate(document), inert = populate(inactive), restored = populate(document);
  return [live.nodeType, inert.nodeType, inert.nodeName, inert.textContent, restored.nodeType].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "3|1|B|text|3");
}
