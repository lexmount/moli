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
