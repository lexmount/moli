use super::*;

#[test]
fn attr_node_methods_use_native_identity_across_documents_and_realms() {
    let mut vm = new_parsed_test_vm(
        "https://attr-node-references.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    vm.eval(include_str!("attr_node_references.js")).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__attrNodeReferenceFailures)")
            .unwrap(),
        "[]"
    );
}

#[test]
fn attr_node_references_preserve_removal_identity_attached_values_and_clone_realms() {
    let mut vm = new_parsed_test_vm(
        "https://attr-node-reference-regressions.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    let result = vm
        .eval(include_str!("attr_node_reference_regressions.js"))
        .unwrap();
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(globalThis.__attrReferenceRegressionFailures)")
            .unwrap()
    );
}

#[test]
fn native_attr_wrappers_share_state_across_owner_changes() {
    let mut vm = new_storage_html_test_vm(
        "https://native-attr-wrappers-share-state-across-owner-changes.test/",
    );
    vm.eval(
        r#"
        globalThis.nativeItem = document.createAttributeNS('urn:sample', 'p:item');
        nativeItem.value = 'first';
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "nativeItem").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .unwrap();
        let handler = v8::Object::new(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        assert_eq!(
            global.create_data_property(
                scope,
                crate::util::v8str(scope, "wrapped").into(),
                proxy.into()
            ),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    let result = vm.eval(r#"
        (() => {
          for (const doc of [document, document.implementation.createHTMLDocument('')]) {
            const owner = doc.createElement('span');
            if (owner.setAttributeNodeNS(wrapped) !== null || nativeItem.ownerElement !== owner) return false;
            owner.setAttributeNS('urn:sample', 'p:item', 'changed');
            if (wrapped.value !== 'changed' || nativeItem.value !== 'changed') return false;
            const other = doc.createElement('div');
            try { other.setAttributeNode(wrapped); return false; }
            catch (error) { if (error.name !== 'InUseAttributeError') return false; }
            owner.removeAttributeNode(wrapped);
            if (nativeItem.ownerElement !== null || owner.hasAttributeNS('urn:sample', 'item')) return false;
            other.setAttributeNode(wrapped);
            const replacement = doc.createAttributeNS('urn:sample', 'q:item');
            other.setAttributeNodeNS(replacement);
            if (nativeItem.ownerElement !== null || wrapped.value !== 'changed') return false;
            nativeItem.value = 'again';
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}
