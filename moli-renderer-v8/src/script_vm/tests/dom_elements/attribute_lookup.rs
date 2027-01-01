use super::*;

#[test]
fn attribute_values_convert_before_name_validation() {
    let mut vm = new_parsed_test_vm(
        "https://attribute-values-convert-before-name-validation.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                for (const doc of [document, document.implementation.createDocument(null, "root")]) {
                    const node = doc.createElement("item");
                    const observer = new MutationObserver(() => {});
                    observer.observe(node, {attributes: true});
                    for (const [write, name] of [
                        [value => node.setAttribute("bad name", value), "InvalidCharacterError"],
                        [value => node.setAttributeNS(null, "p:id", value), "NamespaceError"],
                        [value => node.setAttributeNS("urn:test", "xml:lang", value), "NamespaceError"],
                    ]) {
                        const sentinel = {};
                        let reads = 0;
                        const bad = {toString() { reads++; throw sentinel; }};
                        check(caught(() => write(bad)) === sentinel && reads === 1, "conversion wins");
                        const error = caught(() => write({toString() { reads++; return "ok"; }}));
                        check(error?.name === name && reads === 2, name);
                    }
                    check(node.attributes.length === 0 && observer.takeRecords().length === 0, "no mutation");
                    observer.disconnect();
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn namespaced_writes_with_a_new_prefix_report_the_original_local_name_and_value() {
    let mut vm = new_parsed_test_vm(
        "https://attr-namespace-prefix-change-record.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.createElementNS('urn:root', 'item');
  node.setAttributeNS('urn:one', 'p:x', 'first');
  node.setAttributeNS('urn:two', 'p:x', 'second');
  const original = node.getAttributeNodeNS('urn:one', 'x');
  const observer = new MutationObserver(() => {});
  observer.observe(node, {attributeOldValue: true});
  node.setAttributeNS('urn:one', 'other:x', 'updated');
  const records = observer.takeRecords();
  return [
    original.name, original.value, original === node.getAttributeNodeNS('urn:one', 'x'),
    node.attributes.length, node.getAttributeNS('urn:two', 'x'),
    records.length, records[0].attributeNamespace, records[0].attributeName, records[0].oldValue,
  ].join('|');
})()
"#,
        )
        .expect("distinguish namespaced writes to equal qualified attribute names");
    assert_eq!(result, "p:x|updated|true|2|second|1|urn:one|x|first");
}

#[test]
fn attribute_updates_keep_the_namespace_and_prefix_of_the_existing_node() {
    let mut vm = new_parsed_test_vm(
        "https://attribute-updates-keep-the-namespace.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.createElement('div');
  node.setAttributeNS('urn:foreign', 'p:item', 'before');
  const original = node.getAttributeNodeNS('urn:foreign', 'item');
  const observer = new MutationObserver(() => {});
  observer.observe(node, {attributeOldValue: true});
  let calls = 0;
  node.setAttribute('p:item', {toString() { calls++; return 'after'; }});
  const [record, extra] = observer.takeRecords();
  return [calls, node.attributes.length, node.getAttributeNode('p:item') === original,
          original.prefix, original.value, record.attributeName, record.attributeNamespace,
          record.oldValue, extra === undefined].join('|');
})()
"#,
        )
        .expect("update a prefixed attribute through its qualified name");
    assert_eq!(result, "1|1|true|p|after|item|urn:foreign|before|true");
}

#[test]
fn attribute_node_lookup_uses_native_metadata_and_namespace_identity() {
    let mut vm = new_storage_test_vm("https://attribute-lookup.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
                const failures = [];
                const check = (value, label) => { if (!value) failures.push(label); };
                let reads = 0;
                const documents = [document, document.implementation.createHTMLDocument(''),
                    new DOMParser().parseFromString('<root/>', 'application/xml')];
                for (const [index, doc] of documents.entries()) {
                    const element = doc.createElement('section');
                    element.setAttribute('data-value', 'first');
                    element.setAttributeNS('urn:one', 'p:value', 'one');
                    element.setAttributeNS('urn:two', 'p:value', 'two');
                    for (const name of ['getAttribute', 'getAttributeNS']) {
                        Object.defineProperty(element, name, {configurable: true, get() {
                            ++reads;
                            throw new Error('author attribute getter');
                        }});
                    }
                    const attr = element.getAttributeNode('data-value');
                    check(attr?.ownerElement === element, index + '/owner');
                    check(attr === element.attributes.getNamedItem('data-value'), index + '/named-map');
                    check(attr === element.getAttributeNodeNS(null, 'data-value'), index + '/null-namespace');
                    check(element.getAttributeNode('missing') === null, index + '/missing');
                    check(element.getAttributeNodeNS('urn:missing', 'value') === null, index + '/missing-ns');
                    if (index < 2) {
                        check(element.getAttributeNode('DATA-VALUE') === attr, index + '/html-case');
                    } else {
                        check(element.getAttributeNode('DATA-VALUE') === null, index + '/xml-case');
                    }
                    const one = element.getAttributeNodeNS('urn:one', 'value');
                    const two = element.getAttributeNodeNS('urn:two', 'value');
                    check(one !== two && one.namespaceURI === 'urn:one' && two.namespaceURI === 'urn:two', index + '/ns-identity');
                    check(one === element.attributes.getNamedItemNS('urn:one', 'value'), index + '/map-one');
                    check(two === element.attributes.getNamedItemNS('urn:two', 'value'), index + '/map-two');
                    check(element.getAttributeNode('p:value') === one, index + '/first-qualified');
                    check(reads === 0, index + '/lookup-getters');
                    // Poison lookup entry points only; value/mutation fallbacks
                    // are separate paths from attribute-node lookup.
                    delete element.getAttribute;
                    delete element.getAttributeNS;
                    check(attr.value === 'first', index + '/value');
                    check(one.value === 'one' && two.value === 'two', index + '/ns-values');
                    element.setAttribute('data-value', 'second');
                    check(element.getAttributeNode('data-value') === attr && attr.value === 'second', index + '/update');
                    element.removeAttributeNS('urn:one', 'value');
                    check(one.ownerElement === null, index + '/detached-owner');
                    check(element.getAttributeNode('p:value') === two, index + '/remaining-qualified');
                    check(element.getAttributeNodeNS('urn:two', 'value') === two, index + '/retained-ns');
                }
                check(reads === 0, 'public getters not invoked');
                return JSON.stringify(failures);
            })()"#,
        )
        .unwrap(),
        "[]",
    );
}

#[test]
fn attribute_node_lookup_preserves_native_namespaces_and_shared_identity() {
    let mut vm = new_storage_test_vm("https://attribute-node-namespace.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const ns = "http://www.w3.org/1999/xlink";
  const secondary = document.implementation.createHTMLDocument("");
  const results = [];
  for (const doc of [document, secondary]) {
    for (const nsFirst of [false, true]) {
      const element = doc.createElementNS("http://www.w3.org/2000/svg", "script");
      element.setAttributeNS(ns, "xlink:href", "initial");
      element.getAttribute = element.getAttributeNS = () => { throw new Error("overridden getter"); };
      const attr = nsFirst ? element.getAttributeNodeNS(ns, "href")
        : element.getAttributeNode("xlink:href");
      const identity = attr === element.getAttributeNodeNS(ns, "href") &&
        attr === element.getAttributeNode("xlink:href") &&
        attr === element.attributes.item(0) &&
        attr === element.attributes.getNamedItem("xlink:href") &&
        attr === element.attributes.getNamedItemNS(ns, "href");
      const metadata = [attr.name, attr.localName, attr.prefix, attr.namespaceURI];
      delete element.getAttribute;
      delete element.getAttributeNS;
      element.removeAttributeNode(attr);
      element.setAttributeNode(attr);
      attr.value = "changed";
      results.push([metadata, identity, attr.ownerElement === element,
        element.getAttributeNS(ns, "href"), element.attributes.length]);
    }
  }
  return JSON.stringify(results);
})()
"#,
        )
        .expect("attribute node namespace checks should evaluate");
    let expected = serde_json::json!([
        [
            "xlink:href",
            "href",
            "xlink",
            "http://www.w3.org/1999/xlink"
        ],
        true,
        true,
        "changed",
        1
    ]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([expected, expected, expected, expected])
    );
}

#[test]
fn attribute_node_cache_distinguishes_equal_qualified_names_in_different_namespaces() {
    let mut vm = new_storage_test_vm("https://attribute-node-cache-namespace.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const secondary = document.implementation.createHTMLDocument("");
  return JSON.stringify([document, secondary].map(doc => {
    const element = doc.createElementNS("http://www.w3.org/2000/svg", "g");
    element.setAttributeNS("urn:first", "same:name", "first");
    element.setAttributeNS("urn:second", "same:name", "second");
    const first = element.getAttributeNodeNS("urn:first", "name");
    const second = element.getAttributeNodeNS("urn:second", "name");
    const byName = element.getAttributeNode("same:name");
    const indexed = [element.attributes[0], element.attributes[1]];
    second.value = "updated";
    return [first !== second, byName === first, indexed[0] === first, indexed[1] === second,
      first.namespaceURI, second.namespaceURI, first.value, second.value];
  }));
})()
"#,
        )
        .expect("namespace cache identity checks should evaluate");
    let row = serde_json::json!([
        true,
        true,
        true,
        true,
        "urn:first",
        "urn:second",
        "first",
        "updated"
    ]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([row, row])
    );
}
