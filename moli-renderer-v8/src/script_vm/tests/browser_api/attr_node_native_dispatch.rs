use super::*;

#[test]
fn attr_value_snapshot_survives_owner_updates_and_repeated_moves() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const a = document.createElement('a'), b = document.createElement('b');
        const attr = document.createAttribute('data-state');
        attr.value = 'first';
        a.setAttributeNode(attr);
        a.setAttribute('data-state', '🚲 last');
        if (a.removeAttributeNode(attr) !== attr || attr.ownerElement !== null) return 'detach';
        a.setAttribute('data-state', 'unrelated');
        if (attr.value !== '🚲 last' || attr.nodeValue !== attr.value) return 'snapshot';
        attr.value = '';
        b.setAttributeNode(attr);
        if (attr.ownerElement !== b || b.getAttribute('data-state') !== '') return 'move';
        attr.value = 'again';
        b.removeAttribute('data-state');
        return attr.ownerElement === null && attr.value === 'again' ? 'ok' : 'removed';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn installing_an_attribute_clone_detaches_the_original_write_target() {
    let mut vm = new_parsed_test_vm(
        "https://attr-cloned-replacement.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.createElement('div');
  const attr = document.createAttribute('x');
  attr.value = 'one';
  el.setAttributeNode(attr);
  const copy = attr.cloneNode(true);
  copy.value = 'two';
  const before = el.getAttribute('x');
  const removed = el.setAttributeNode(copy);
  removed.value = 'free';
  return [
    before, removed === attr, removed.ownerElement === null, copy.ownerElement === el,
    copy !== attr, el.getAttribute('x'), el.getAttributeNode('x') === copy, attr.value,
  ].join('|');
})()
"#,
        )
        .expect("isolate attribute writes after installing a clone");
    assert_eq!(result, "one|true|true|true|true|two|true|free");
}

#[test]
fn attribute_node_methods_share_native_dispatch_across_documents_and_realms() {
    let mut vm = new_parsed_test_vm(
        "https://attr-dispatch.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    vm.eval(include_str!("../fixtures/attr-node-native-dispatch.js"))
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(__attrDispatchFailures)").unwrap(),
        "[]"
    );
}

#[test]
fn attribute_node_replacement_and_stale_removal_keep_owners_in_sync() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const doc of [document, document.implementation.createHTMLDocument('')]) {
            const node = doc.createElement('span');
            const a = doc.createAttribute('title');
            const b = doc.createAttribute('title');
            a.value = 'first';
            b.value = 'second';
            if (node.setAttributeNode(a) !== null || node.setAttributeNodeNS(b) !== a)
                return 'replace';
            if (a.ownerElement !== null || b.ownerElement !== node) return 'owners';
            try { node.removeAttributeNode(a); return 'stale'; }
            catch (e) { if (e.name !== 'NotFoundError') return e.name; }
            if (node.getAttributeNode('title') !== b || node.getAttribute('title') !== 'second')
                return 'lost current';
            if (node.removeAttributeNode(b) !== b || b.ownerElement !== null) return 'remove';
            if (node.setAttributeNode(a) !== null || node.getAttribute('title') !== 'first')
                return 'reuse';
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
