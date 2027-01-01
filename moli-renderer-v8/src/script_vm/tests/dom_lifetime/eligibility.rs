use super::*;

#[test]
fn author_shadow_and_template_edges_keep_the_tree_alive_in_both_directions() {
    let mut vm = detached_vm();
    // The main document owns a single shared template contents document.
    vm.eval("void document.createElement('template').content")
        .unwrap();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    for hold in ["host", "leaf"] {
        vm.eval(&format!(r#"(() => {{
            const container = document.body.appendChild(document.createElement("article"));
            container.innerHTML = "<span>row</span>".repeat(100);
            const host = container.appendChild(document.createElement("div"));
            const before = () => {{}};
            host.addEventListener("before", before);
            const shadow = host.attachShadow({{mode: "open"}});
            host.addEventListener("after", () => globalThis.calls++);
            host.removeEventListener("before", before);
            const template = shadow.appendChild(document.createElement("template"));
            const contents = template.content;
            const leaf = contents.appendChild(document.createElement("b"));
            leaf.marker = 42;
            globalThis.refs = [container, host, shadow, template, contents, leaf].map(n => new WeakRef(n));
            globalThis.held = {hold};
            globalThis.calls = 0;
            container.remove();
        }})()"#)).unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(vm.eval(r#"(() => {
            const [container, host, shadow, template, contents, leaf] = refs.map(r => r.deref());
            if (!host || !leaf) return false;
            host.dispatchEvent(new Event("after"));
            return calls === 1 && host.parentNode === container && container.childElementCount === 101 &&
                host.shadowRoot === shadow && shadow.host === host && shadow.firstChild === template &&
                template.content === contents && contents.firstChild === leaf && leaf.marker === 42 &&
                leaf.ownerDocument === contents.ownerDocument;
        })()"#).unwrap(), "true", "{hold}");
        vm.eval("held = null").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.eval("refs.every(r => !r.deref())").unwrap(),
            "true",
            "{hold}"
        );
        assert!(!vm._context_host.borrow().dom_host().has_shadow_roots());
        assert_eq!(live_nodes(&vm), baseline, "{hold}");
    }
}

#[test]
fn shared_stylesheet_notifies_live_adopters_without_retaining_removed_hosts() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
        const sheet = new CSSStyleSheet();
        document.adoptedStyleSheets = [sheet];
        globalThis.hosts = [false, true].map(hold => {
            const host = document.body.appendChild(document.createElement("div"));
            const shadow = host.attachShadow({mode: "open"});
            shadow.adoptedStyleSheets = [sheet];
            if (hold) globalThis.held = shadow.adoptedStyleSheets;
            host.remove();
            return new WeakRef(host);
        });
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const host = hosts[1].deref();
        if (hosts[0].deref() || !host || held !== host.shadowRoot.adoptedStyleSheets) return false;
        document.body.appendChild(host);
        document.adoptedStyleSheets[0].replaceSync("body { color: red } :host { color: blue }");
        const updated = getComputedStyle(document.body).color === "rgb(255, 0, 0)" &&
            getComputedStyle(host).color === "rgb(0, 0, 255)";
        host.remove();
        globalThis.held = null;
        return updated;
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        document.adoptedStyleSheets[0].replaceSync("body { color: green }");
        return !hosts[1].deref() && getComputedStyle(document.body).color === "rgb(0, 128, 0)";
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn a_parsed_template_keeps_its_contents_after_import_into_the_heap() {
    ScriptVm::initialize_for_dom_lifetime_tests();
    let mut vm = new_parsed_test_vm(
        "https://template.test/",
        "<!doctype html><body><template><span>kept</span></template></body>",
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const template = document.body.firstChild;
        const leaf = template.content.firstChild;
        globalThis.ref = new WeakRef(template);
        globalThis.held = leaf;
        template.remove();
        return leaf.textContent;
    })()"#
        )
        .unwrap(),
        "kept"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("ref.deref().content.firstChild === held").unwrap(),
        "true"
    );
    vm.eval("held = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!ref.deref()").unwrap(), "true");
}

#[test]
fn inactive_resources_and_custom_elements_do_not_pin_detached_siblings() {
    let mut vm = detached_vm();
    vm.eval(
        r#"customElements.define("x-upgraded", class extends HTMLElement {
        connectedCallback() { this.connected = true; }
        disconnectedCallback() { this.gone = true; }
    })"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    for markup in [
        "<img>",
        "<svg><path d='M0 0L1 1'/></svg>",
        "<canvas></canvas>",
        "<x-unregistered></x-unregistered>",
        "<x-upgraded></x-upgraded>",
    ] {
        vm.eval(&format!(
            r#"(() => {{
            const container = document.createElement("div");
            container.innerHTML = "<article><span>row</span></article>".repeat(100) + "{markup}";
            const leaf = container.lastElementChild;
            leaf.marker = 42;
            document.body.appendChild(container);
            container.remove();
            globalThis.record = [container, leaf].map(node => new WeakRef(node));
            globalThis.held = container.firstChild.firstChild;
        }})()"#
        ))
        .unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.eval(
                r#"(() => {
            const root = held.parentNode.parentNode;
            const leaf = root.lastElementChild;
            return root === record[0].deref() && leaf === record[1].deref() &&
                leaf.marker === 42 && root.childElementCount === 101 &&
                (leaf.localName !== 'x-upgraded' || (leaf.connected && leaf.gone));
        })()"#
            )
            .unwrap(),
            "true",
            "{markup}"
        );
        vm.eval("held = null").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.eval("record.every(ref => !ref.deref())").unwrap(),
            "true",
            "{markup}"
        );
        assert_eq!(live_nodes(&vm), baseline, "{markup}");
    }
}

#[test]
fn collected_snapshot_descendants_release_inline_style_metadata() {
    let mut vm = detached_vm();
    let document = vm.document_handle_for_test();
    let baseline = vm.inline_style_base_url_count_for_document_for_test(document);
    for _ in 0..3 {
        vm.eval(
            r#"(() => {
            const list = document.body.appendChild(document.createElement('ul'));
            for (let i = 0; i < 64; i++) {
                const row = list.appendChild(document.createElement('li'));
                row.id = 'row-' + i;
                row.setAttribute('style', 'color: red');
            }
            globalThis.held = list.firstChild;
        })()"#,
        )
        .unwrap();
        let handles = (0..64)
            .map(|i| {
                vm.element_handle_by_id_for_test(&format!("row-{i}"))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            vm.computed_style_export_values_for_document_snapshot(handles)
                .len(),
            64
        );
        vm.eval("held.parentNode.remove()").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.inline_style_base_url_count_for_document_for_test(document),
            baseline + 64
        );
        assert_eq!(
            vm.eval("held.parentNode.lastChild.style.color").unwrap(),
            "red"
        );
        vm.eval("held = null").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.inline_style_base_url_count_for_document_for_test(document),
            baseline
        );
    }
}

#[test]
fn inspector_ids_keep_a_live_node_stable_without_owning_each_removed_subtree() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    let agent = vm._context_host.borrow().renderer_dom_agent_state();
    for _ in 0..3 {
        vm.eval(
            r#"globalThis.boxNode = document.body.appendChild(document.createElement("div"));
               boxNode.innerHTML = "<article><span>Product</span></article>".repeat(100);
               globalThis.weakBox = new WeakRef(boxNode); void 0"#,
        )
        .unwrap();
        let (node, id) = {
            let host = vm._context_host.borrow();
            let dom = host.dom_host();
            let node = dom
                .first_child(dom.document_body_handle().unwrap())
                .unwrap();
            (
                node,
                host.renderer_backend_node_id_for_live_handle(node).unwrap(),
            )
        };
        vm.eval("boxNode.remove()").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm._context_host
                .borrow()
                .renderer_backend_node_id_for_live_handle(node),
            Some(id)
        );
        assert_eq!(vm.eval("weakBox.deref().childElementCount").unwrap(), "100");
        vm.eval("boxNode = null").unwrap();
        collect_at_boundary(&mut vm);
        assert!(agent.backend_node_key_for_id(id).is_none());
        assert_eq!(vm.eval("!weakBox.deref()").unwrap(), "true");
        assert_eq!(live_nodes(&vm), baseline);
    }
}

#[cfg(feature = "devtools")]
fn file_chooser_vm() -> StandaloneScriptVmHarness {
    let mut vm = detached_vm();
    vm.set_root_document_lifecycle(
        crate::runtime::RendererDocumentLifecycleJournalHandle::new_initial(
            crate::runtime::PageId::new_for_testing(95),
        ),
    );
    vm
}

#[cfg(feature = "devtools")]
#[test]
fn discarded_unsubscribed_and_retyped_file_choosers_release_the_detached_tree() {
    let mut vm = file_chooser_vm();
    let agent = vm._context_host.borrow().renderer_dom_agent_state();
    for mode in ["discarded", "unsubscribed", "retyped"] {
        vm.eval(
            r#"(() => {
            const root = document.body.appendChild(document.createElement("div"));
            root.innerHTML = '<input type="file">' + '<span>row</span>'.repeat(32);
            globalThis.chooserRoot = new WeakRef(root);
            root.firstChild.click();
            root.remove();
        })()"#,
        )
        .unwrap();
        let activations = vm.take_pending_file_chooser_activations();
        assert_eq!(activations.len(), 1);
        let id = activations[0].backend_node_id();
        collect_at_boundary(&mut vm);
        assert!(agent.backend_node_resolves_while_detached(id));
        let subscription = std::sync::Arc::new(());
        if mode != "discarded" {
            activations[0].delivered_to(&subscription);
        }
        drop(activations);
        if mode == "unsubscribed" {
            drop(subscription);
        } else if mode == "retyped" {
            vm.eval(
                r#"(() => {
                const input = chooserRoot.deref().firstChild;
                input.type = "text";
                input.type = "file";
            })()"#,
            )
            .unwrap();
        }
        assert!(!agent.backend_node_resolves_while_detached(id), "{mode}");
        collect_at_boundary(&mut vm);
        assert_eq!(vm.eval("!chooserRoot.deref()").unwrap(), "true", "{mode}");
        assert!(agent.backend_node_key_for_id(id).is_none());
    }
}

#[cfg(feature = "devtools")]
#[test]
fn a_file_chooser_owns_the_input_until_the_selection_or_cancel_is_delivered() {
    let chosen = crate::dom::native::SelectedFile {
        name: "chosen.txt".into(),
        data: b"abc".to_vec().into(),
        mime_type: "text/plain".into(),
        relative_path: String::new(),
        last_modified: 7.0,
    };
    for repeated in [false, true] {
        let mut vm = file_chooser_vm();
        let baseline = live_nodes(&vm);
        vm.eval(
            r#"(() => {
            const element = document.createElement("input");
            element.type = "file";
            document.body.appendChild(element);
            globalThis.inputRef = new WeakRef(element);
        })()"#,
        )
        .unwrap();
        let (agent, node, id) = {
            let host = vm._context_host.borrow();
            let dom = host.dom_host();
            let node = dom
                .first_child(dom.document_body_handle().unwrap())
                .unwrap();
            let id = host.renderer_backend_node_id_for_live_handle(node).unwrap();
            (host.renderer_dom_agent_state(), node, id)
        };
        // A second selection of the same file takes the cancel path.
        if repeated {
            assert!(
                vm.set_file_input_files(node, vec![chosen.clone()], false)
                    .unwrap()
            );
        }
        let subscription = std::sync::Arc::new(());
        vm.eval("inputRef.deref().click()").unwrap();
        let activations = vm.take_pending_file_chooser_activations();
        assert_eq!(activations.len(), 1);
        assert_eq!(activations[0].backend_node_id(), id);
        activations[0].delivered_to(&subscription);
        drop(activations);
        vm.eval(
            r#"(() => {
            const input = inputRef.deref();
            globalThis.chooserEvents = [];
            for (const name of ["input", "change", "cancel"]) {
                input.addEventListener(name, event => chooserEvents.push(event.type));
            }
            input.remove();
        })()"#,
        )
        .unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(vm.eval("!!inputRef.deref()").unwrap(), "true");
        assert!(
            vm.set_file_input_files(node, vec![chosen.clone()], false)
                .unwrap()
        );
        assert!(!agent.backend_node_resolves_while_detached(id));
        assert_eq!(
            vm.eval("chooserEvents.join(',')").unwrap(),
            if repeated { "cancel" } else { "input,change" }
        );
        collect_at_boundary(&mut vm);
        assert!(agent.backend_node_key_for_id(id).is_none());
        assert_eq!(vm.eval("!inputRef.deref()").unwrap(), "true");
        assert_eq!(live_nodes(&vm), baseline);
    }
}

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

#[test]
fn opaque_range_back_edges_and_disconnected_controls_are_collectible() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.refs = ['cycle', 'changed', 'removed'].map(mode => {
            const input = document.createElement('input');
            input.value = 'abc';
            const range = input.createValueRange(1, 3);
            input.range = range;
            if (mode === 'changed') {
                globalThis.changed = range;
                input.type = 'checkbox';
            }
            if (mode === 'removed') {
                globalThis.removed = range;
                document.body.append(input);
                input.remove();
            }
            return new WeakRef(input);
        });
        void 0
    "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(ref => !ref.deref())").unwrap(), "true");
    assert_eq!(
        vm.eval("changed.endOffset === 0 && removed.endOffset === 0")
            .unwrap(),
        "true"
    );
}
