use super::*;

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
