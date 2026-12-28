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

#[test]
fn oilpan_registry_metadata_does_not_retain_abandoned_clone_cycles() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    let associations = vm.custom_element_registry_association_count_for_test();
    for _ in 0..3 {
        assert_eq!(
            vm.eval(
                r#"(() => {
            const source = document.createElement("span");
            source.innerHTML = "<i>a</i><b>b</b><q>c</q><b>d</b>";
            globalThis.probes = Array.from({length: 32}, () => {
                const clone = source.cloneNode(true);
                clone.firstChild.firstChild.again = clone;
                return new WeakRef(clone);
            });
            return probes.every(ref => {
                const clone = ref.deref();
                return clone !== source && clone.textContent === "abcd" &&
                    clone.firstChild.firstChild.again === clone &&
                    clone.customElementRegistry === customElements &&
                    clone.lastChild.customElementRegistry === customElements;
            });
        })()"#
            )
            .unwrap(),
            "true"
        );
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.eval("probes.every(ref => !ref.deref())").unwrap(),
            "true"
        );
        assert_eq!(
            vm.custom_element_registry_association_count_for_test(),
            associations
        );
        assert_eq!(live_nodes(&vm), baseline);
    }
}

#[test]
fn oilpan_retained_clone_preserves_explicit_registry_and_import_fallback_across_collection() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    let associations = vm.custom_element_registry_association_count_for_test();
    assert_eq!(vm.eval(r#"(() => {
        globalThis.scoped = new CustomElementRegistry();
        globalThis.fallback = new CustomElementRegistry();
        const original = document.createElement("article");
        original.append(
            document.createElement("i", {customElementRegistry: scoped}),
            document.createElement("q", {customElementRegistry: null})
        );
        const clone = original.cloneNode(true);
        clone.saved = 41;
        clone.lastChild.saved = 42;
        globalThis.held = clone.firstChild;
        globalThis.imported = document.importNode(original, {customElementRegistry: fallback});
        globalThis.refs = [clone, held, clone.lastChild, imported, imported.lastChild].map(n => new WeakRef(n));
        return clone.customElementRegistry === customElements &&
            held.customElementRegistry === scoped && clone.lastChild.customElementRegistry === null &&
            imported.customElementRegistry === customElements &&
            imported.firstChild.customElementRegistry === scoped &&
            imported.lastChild.customElementRegistry === fallback;
    })()"#).unwrap(), "true");
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
        const clone = held.parentNode;
        if (clone !== refs[0].deref() || held !== refs[1].deref() ||
            clone.lastChild !== refs[2].deref() || imported !== refs[3].deref() ||
            imported.lastChild !== refs[4].deref()) return false;
        const container = document.createElement("aside", {customElementRegistry: fallback});
        container.append(clone, imported);
        // Even the explicit default must survive moving below a different registry.
        return clone.saved === 41 && clone.lastChild.saved === 42 &&
            clone.customElementRegistry === customElements &&
            held.customElementRegistry === scoped && clone.lastChild.customElementRegistry === null &&
            imported.customElementRegistry === customElements &&
            imported.firstChild.customElementRegistry === scoped &&
            imported.lastChild.customElementRegistry === fallback;
    })()"#).unwrap(), "true");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const ok = held.parentNode.saved === 41 &&
            held.parentNode.parentNode.customElementRegistry === fallback &&
            held.customElementRegistry === scoped &&
            held.nextSibling.customElementRegistry === null &&
            imported.firstChild.customElementRegistry === scoped &&
            imported.lastChild.customElementRegistry === fallback;
        held = imported = null;
        return ok;
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(ref => !ref.deref())").unwrap(), "true");
    assert_eq!(
        vm.custom_element_registry_association_count_for_test(),
        associations
    );
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn oilpan_retiring_registry_keys_preserves_live_retarget_order() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let ordered = |vm: &StandaloneScriptVmHarness| {
        vm._context_host
            .borrow()
            .custom_element_registry_associations_in_order()
            .collect::<Vec<_>>()
    };
    let baseline = ordered(&vm);
    vm.eval(
        r#"globalThis.scoped = new CustomElementRegistry();
        globalThis.items = Array.from({length: 24}, (_, i) => {
            const item = document.createElement("section", {
                customElementRegistry: i % 2 ? scoped : null
            });
            item.value = i;
            return item;
        }); void 0"#,
    )
    .unwrap();
    let mut expected = ordered(&vm);
    assert_eq!(expected.len(), baseline.len() + 24);
    vm.eval("items.splice(7, 1); void 0").unwrap();
    collect_at_boundary(&mut vm);
    expected.remove(baseline.len() + 7);
    assert_eq!(ordered(&vm), expected);
    vm.eval(
        r#"items = [items[1], items[11], items[20]];
        for (let i = 0; i < 64; ++i) document.createTextNode("drop");
        void 0"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let live = &expected[baseline.len()..];
    let mut remaining = baseline.clone();
    remaining.extend([live[1], live[11], live[20]]);
    assert_eq!(ordered(&vm), remaining);
    assert_eq!(
        vm.eval(
            "items.every(item => item.customElementRegistry === (item.value % 2 ? scoped : null))"
        )
        .unwrap(),
        "true"
    );
    vm.eval("items = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(ordered(&vm), baseline);
}
