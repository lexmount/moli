use super::*;

#[test]
fn oilpan_follows_a_detached_form_and_fragment_from_an_ordinary_list_item() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
            const fragment = document.createDocumentFragment();
            const form = document.createElement('form');
            fragment.appendChild(form);
            form.innerHTML = '<output name="total">42</output><ul><li>row</li></ul>';
            const output = form.firstElementChild;
            output.marker = 17;
            fragment.marker = 19;
            globalThis.row = form.lastElementChild.firstElementChild;
            globalThis.refs = [fragment, form, output, row].map(x => new WeakRef(x));
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const form = row.parentNode.parentNode;
                const output = form.firstElementChild;
                return refs.every(ref => ref.deref()) && output.form === form &&
                    output.marker === 17 && output.value === '42' &&
                    form.parentNode.marker === 19;
            })()"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("row = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(ref => !ref.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn oilpan_keeps_the_control_until_its_last_opaque_range_disconnects() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const input = document.createElement('input');
            input.value = 'abc';
            globalThis.range = input.createValueRange(1, 3);
            globalThis.control = new WeakRef(input);
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("control.deref().value === 'abc' && range.endOffset === 3")
            .unwrap(),
        "true"
    );
    vm.eval("range.disconnect()").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!control.deref()").unwrap(), "true");
}

#[tokio::test]
async fn oilpan_queued_toggle_only_keeps_its_own_target_alive() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://toggle-gc.test/");
    vm.eval(
        r#"(() => {
            const details = document.createElement('details');
            details.marker = 21;
            details.addEventListener('toggle', e => { globalThis.seen = e.target.marker; });
            details.open = true;
            globalThis.targetRef = new WeakRef(details);
            globalThis.otherRef = new WeakRef(document.createElement('article'));
        })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([!!targetRef.deref(), !!otherRef.deref()])")
            .unwrap(),
        "[true,false]"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .unwrap()
    );
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval("seen === 21 && !targetRef.deref()").unwrap(),
        "true"
    );
}

#[test]
fn adopted_ordinary_nodes_release_document_facades_and_registry_entries() {
    let mut vm = detached_vm();
    vm.eval("void document.implementation; void customElements")
        .unwrap();
    let registrations = |vm: &ScriptVm| {
        vm._context_host
            .borrow()
            .custom_element_registry_associations_in_order()
            .count()
    };
    let initial = registrations(&vm);
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
        const d = document.implementation.createHTMLDocument("source");
        const tree = d.body.appendChild(d.createElement("div"));
        const leaf = tree.appendChild(d.createElement("i"));
        leaf.marker = 42;
        globalThis.refs = [d, tree, leaf].map(node => new WeakRef(node));
        globalThis.held = document.adoptNode(tree);
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        held.ownerDocument === document, held.firstChild.ownerDocument === document,
        held.customElementRegistry === customElements, held.firstChild.marker
    ].join()"#
        )
        .unwrap(),
        "true,true,true,42"
    );
    vm.eval("held = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("refs.map(r=>!!r.deref()).join()").unwrap(),
        "false,false,false"
    );
    assert_eq!(registrations(&vm), initial);
    assert_eq!(live_nodes(&vm), baseline);
}
