use super::*;

#[test]
fn document_import_preserves_registry_scopes_when_cloning_shadow_trees() {
    let mut vm = new_storage_page_task_executor_test_vm("https://document-clone-registry.test/");
    vm.eval(include_str!("document_clone_registry_scopes_v2.js"))
        .expect("Document clone registry matrix should evaluate");
    assert_eq!(
        vm.eval("JSON.stringify(__documentCloneRegistryResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__documentCloneRegistryResults.complete && __documentCloneRegistryResults.total === 3960 && __documentCloneRegistryResults.passed === 3960")
            .unwrap(),
        "true"
    );
}

#[test]
fn document_import_and_adopt_use_webidl_node_and_dictionary_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://document-import-adopt.test/");
    vm.eval(include_str!("document_import_adopt_webidl.js"))
        .expect("Document import/adopt WebIDL matrix should evaluate");
    assert_eq!(
        vm.eval_after_selected_page_tasks(
            "JSON.stringify(__documentImportAdoptResults.checks.filter(row => !row.passed))"
        )
        .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__documentImportAdoptResults.complete && __documentImportAdoptResults.total === 1350 && __documentImportAdoptResults.passed === 1350")
            .unwrap(),
        "true"
    );
}

#[test]
fn document_import_and_adopt_accept_real_arguments_and_reject_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://document-import-proxy.test/");
    vm.eval(
        r#"
        globalThis.__importElement = document.createElement('section');
        __importElement.appendChild(document.createTextNode('text'));
        globalThis.__importDocument = document;
        globalThis.__importRegistry = customElements;
        globalThis.__importTraps = 0;
        globalThis.__importTrap = () => { __importTraps++; throw Error('author trap'); };
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const clone = Document.prototype.importNode.call(__importDocument, __importElement,
            { customElementRegistry: __importRegistry, selfOnly: true });
        if (clone === __importElement || clone.ownerDocument !== document || clone.childNodes.length !== 0) return 'clone';
        const adopted = Document.prototype.adoptNode.call(__importDocument, __importElement);
        if (adopted !== __importElement || !Node.prototype.isSameNode.call(adopted, __importElement)) return 'adopt';
        for (const [method, receiver, node] of [
            ['importNode', __importDocument, new Proxy(__importElement, {get: __importTrap, getPrototypeOf: __importTrap})],
            ['adoptNode', __importDocument, new Proxy(__importElement, {get: __importTrap, getPrototypeOf: __importTrap})],
            ['importNode', new Proxy(__importDocument, {get: __importTrap, getPrototypeOf: __importTrap}), __importElement],
            ['adoptNode', new Proxy(__importDocument, {get: __importTrap, getPrototypeOf: __importTrap}), __importElement],
        ]) {
            let reads = 0, error;
            try { Document.prototype[method].call(receiver, node, { get customElementRegistry() { reads++; return undefined; } }); }
            catch (caught) { error = caught; }
            if (!(error instanceof TypeError) || reads !== 0) return 'author proxy';
        }
        return __importTraps === 0 ? 'ok' : 'trap';
    })()"#).unwrap(), "ok");
}
