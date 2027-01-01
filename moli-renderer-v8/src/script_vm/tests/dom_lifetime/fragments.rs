use super::*;

#[test]
fn detached_fragment_delivers_records_and_updates_the_animation_index_on_connection() {
    let mut vm = detached_vm();
    let has_inline = |vm: &ScriptVm| {
        let host = vm._context_host.borrow();
        crate::native_bridge::animation::css::document_has_inline_css_lifecycle(
            &host,
            host.document_handle(),
        )
    };
    assert!(!has_inline(&vm));
    assert_eq!(
        vm.eval(
            r#"
            globalThis.box = document.createElement("section");
            const records = new MutationObserver(() => {});
            records.observe(box, {childList: true});
            box.innerHTML = '<b></b><p><span style="transition:opacity 5s"></span></p><i></i>';
            const changes = records.takeRecords();
            changes.length === 1 && changes[0].target === box &&
                changes[0].addedNodes.length === 3 &&
                changes[0].addedNodes[1] === box.children[1]
            "#,
        )
        .unwrap(),
        "true"
    );
    assert!(!has_inline(&vm));
    collect_at_boundary(&mut vm);
    vm.eval("document.body.appendChild(box)").unwrap();
    assert!(has_inline(&vm));
    vm.eval("box.remove()").unwrap();
    assert!(!has_inline(&vm));
    vm.eval("document.body.insertBefore(box, null)").unwrap();
    assert!(has_inline(&vm));
}

#[test]
fn fragment_connection_observes_frame_owners_added_by_reactions_and_in_shadow_trees() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
            customElements.define("x-add-frame", class extends HTMLElement {
                connectedCallback() {
                    this.nextElementSibling.appendChild(document.createElement("iframe"));
                }
            });
            const fragment = document.createDocumentFragment();
            fragment.appendChild(document.createElement("x-add-frame"));
            const target = fragment.appendChild(document.createElement("div"));
            document.body.appendChild(fragment);
            const frame = target.firstChild;
            if (!frame || frame.contentWindow === null) return "reaction";

            const owner = document.createElement("div");
            const shadow = owner.attachShadow({mode:"closed"});
            const nested = shadow.appendChild(document.createElement("iframe"));
            if (nested.contentWindow !== null) return "detached";
            fragment.appendChild(owner);
            document.body.insertBefore(fragment, target);
            return nested.contentWindow !== null && nested.contentDocument !== null;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn oilpan_fragment_splice_preserves_old_snapshots_and_all_reparented_pages() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        document.body.innerHTML = '<section><b></b><i></i></section>';
        globalThis.fragment = document.createDocumentFragment();
        for (let i = 0; i < 600; i++) fragment.appendChild(document.createElement('span'));
        globalThis.mid = fragment.firstChild;
        for (let i = 0; i < 300; i++) mid = mid.nextSibling;
        mid.marker = 42;
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let before = vm._context_host.borrow().dom_host().dom().clone();
    let source = before
        .nodes()
        .find(|node| node.is_document_fragment() && node.first_child().is_some())
        .unwrap()
        .id();
    let rows = before.child_ids(source).collect::<Vec<_>>();
    assert_eq!(rows.len(), 600);
    let parent = before
        .nodes()
        .find(|node| node.is_html_element_named("section"))
        .unwrap()
        .id();
    let first = before.first_child(parent).unwrap();
    let last = before.last_child(parent).unwrap();
    vm.eval(
        r#"
        const target = document.body.firstChild;
        target.insertBefore(fragment, target.lastChild);
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let after = vm._context_host.borrow().dom_host().dom().clone();
    assert!(after.first_child(source).is_none());
    assert!(after.last_child(source).is_none());
    let expected = std::iter::once(first)
        .chain(rows.iter().copied())
        .chain([last]);
    assert!(after.child_ids(parent).eq(expected.clone()));
    assert!(after.child_ids_reversed(parent).eq(expected.rev()));
    for row in rows {
        assert_eq!(before.parent_node(row), Some(source));
        assert_eq!(after.parent_node(row), Some(parent));
    }
    assert!(before.child_ids(parent).eq([first, last]));
    assert_eq!(
        vm.eval("mid.parentNode === target && mid.marker === 42")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_fragment_parse_keeps_deep_parents_and_inert_document_owners_distinct() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.box = document.createElement('section');
        box.innerHTML = '<div>'.repeat(48)
          + '<template><b>inert</b></template><b>live</b>'
          + '</div><i>x</i>'.repeat(48);
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval(
        r#"
        (() => {
            let node = box;
            for (let depth = 0; depth < 48; ++depth) {
                const next = node.firstElementChild;
                if (next.parentNode !== node || next.ownerDocument !== document ||
                    next.nextElementSibling.textContent !== 'x') return 'parent ' + depth;
                node = next;
            }
            const inert = node.firstElementChild.content;
            if (inert.ownerDocument === document ||
                inert.firstChild.ownerDocument !== inert.ownerDocument ||
                inert.firstChild.textContent !== 'inert') return 'template';
            return node.lastChild.ownerDocument === document && node.lastChild.textContent === 'live';
        })()
        "#,
    ).unwrap(), "true");
}

#[test]
fn tree_insertion_validates_wrapped_positions_in_dom_order() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
            const outer = document.createElement("div");
            const inner = outer.appendChild(document.createElement("span"));
            const elsewhere = document.createElement("h1");
            const text = inner.appendChild(document.createTextNode("ok"));
            const attr = document.createAttribute("test");
            const error = operation => {
                try { operation(); return "accepted"; } catch (e) { return e.name; }
            };
            const errors = [
                error(() => inner.insertBefore(outer, elsewhere)),
                error(() => inner.insertBefore(attr, elsewhere)),
                error(() => text.insertBefore(elsewhere, inner)),
                error(() => inner.insertBefore(elsewhere, elsewhere)),
                error(() => document.appendChild(inner)),
                error(() => outer.appendChild(outer)),
                error(() => outer.appendChild(document)),
                error(() => outer.insertBefore({}, text)),
            ];
            const host = document.createElement("div");
            const shadow = host.attachShadow({mode:"open"});
            const child = shadow.appendChild(document.createElement("div"));
            errors.push(error(() => child.appendChild(host)));
            if (outer.firstChild !== inner || text.parentNode !== inner ||
                elsewhere.parentNode !== null || host.parentNode !== null ||
                child.parentNode !== shadow) return "tree changed";
            return errors.join(",");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "HierarchyRequestError,NotFoundError,HierarchyRequestError,NotFoundError,",
            "HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,TypeError,",
            "HierarchyRequestError"
        )
    );
}

#[test]
fn tree_insertion_releases_positions_before_reactions_and_moves() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
            const parent = document.createElement("div");
            const sibling = parent.appendChild(document.createTextNode("tail"));
            const next = document.createElement("p");
            document.body.appendChild(parent);
            document.body.appendChild(next);
            const seen = [];
            customElements.define("x-insert-move", class extends HTMLElement {
                connectedCallback() {
                    seen.push(this.parentNode);
                    if (this.parentNode === parent) {
                        next.appendChild(this);
                        parent.removeChild(sibling);
                    }
                }
            });
            const node = document.createElement("x-insert-move");
            const view = parent.childNodes;
            const result = parent.insertBefore(node, sibling);
            if (seen.length !== 2 || seen[0] !== parent || seen[1] !== next ||
                result !== node || view.length || next.firstChild !== node) return false;
            const fragment = document.createDocumentFragment();
            const a = fragment.appendChild(document.createElement("b"));
            const b = fragment.appendChild(document.createElement("i"));
            const c = fragment.insertBefore(document.createTextNode("b"), b);
            fragment.insertBefore(a, a);
            if (parent.insertBefore(fragment, null) !== fragment) return false;
            return fragment.firstChild === null && view === parent.childNodes &&
                   view.length === 3 && view[0] === a && view[1] === c && view[2] === b;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn synchronous_insertion_scripts_only_enqueue_reactions_for_their_own_changes() {
    let mut vm = detached_vm();
    let events = vm
        .eval(
            r#"(() => {
        const log = [];
        customElements.define("x-insertion", class extends HTMLElement {
            connectedCallback() { log.push("connect"); }
            disconnectedCallback() { log.push("disconnect"); }
        });
        globalThis.mutateDuringMove = root => {
            log.push("script");
            const child = root.querySelector("x-insertion");
            if (child) child.remove();
            else root.appendChild(document.createElement("x-insertion"));
            log.push("done");
        };
        const results = [];
        for (const move of [(p,n) => p.appendChild(n), (p,n) => p.insertBefore(n,null),
                            (p,n) => p.append(n)]) {
            for (const remove of [false,true]) {
                const root = document.createElement("section");
                const dest = document.createElement("div");
                const script = root.appendChild(document.createElement("script"));
                script.type = "text/plain";
                script.text = "mutateDuringMove(document.currentScript.parentNode)";
                if (remove) root.appendChild(document.createElement("x-insertion"));
                document.body.append(root,dest);
                script.type = "text/javascript";
                log.length = 0;
                move(dest,root);
                results.push(log.join(","));
                dest.remove();
            }
        }
        return results.join("|");
    })()"#,
        )
        .unwrap();
    let pair = "script,connect,done|script,disconnect,connect,disconnect,done";
    assert_eq!(events, [pair; 3].join("|"));
}

#[test]
fn ordinary_reparent_keeps_only_form_state_inside_the_moving_subtree() {
    let mut vm = detached_vm();
    let events = vm
        .eval(
            r#"
        (() => {
            const log = [];
            customElements.define("x-moved-control", class extends HTMLElement {
                static formAssociated = true;
                connectedCallback() { log.push("connect"); }
                disconnectedCallback() { log.push("disconnect"); }
                formAssociatedCallback(form) { log.push(form?.id ?? null); }
                formDisabledCallback(value) { log.push(value); }
            });
            const form = document.body.appendChild(document.createElement("form"));
            form.id = "owner";
            const left = form.appendChild(document.createElement("fieldset"));
            const right = form.appendChild(document.createElement("fieldset"));
            left.disabled = right.disabled = true;
            const node = left.appendChild(document.createElement("x-moved-control"));
            log.length = 0;
            right.appendChild(node);
            form.insertBefore(right, left);
            document.body.appendChild(form);
            return JSON.stringify(log);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        events,
        r#"["disconnect",null,false,"connect","owner",true,"disconnect",null,"connect","owner","disconnect","connect"]"#
    );
}

#[test]
fn oilpan_fragment_children_survive_reparenting_and_separate_collection_boundaries() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.container = document.createElement("div");
        container.innerHTML = "<span>payload</span>".repeat(2048);
        globalThis.heldText = container.childNodes[1024].firstChild;
        heldText.tag = 42;
        globalThis.freed = new WeakRef(container.firstChild.firstChild);
    "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
        (() => {
            if (heldText.parentElement.parentElement !== container ||
                heldText !== container.childNodes[1024].firstChild ||
                container.textContent !== "payload".repeat(2048)) return false;
            document.body.appendChild(heldText);
            container = null;
            return true;
        })()
    "#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
        heldText === document.body.lastChild && heldText.tag === 42 &&
        heldText.data === "payload" && freed.deref() === undefined
    "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_fragment_cursor_keeps_snapshots_across_a_nested_parse_and_gc() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
        // SAFETY: This entered scope owns the host. No script runs during
        // these builds. The snapshots contain only copied Rust values.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let outer = host.fragment_nodes(document);
        let nested = host.fragment_nodes(document);
        let host = host.dom_host_mut();
        let root = host.create_document_fragment();
        let other = host.create_document_fragment();
        // Keep the original fragment on a different page from its children.
        for _ in 0..270 {
            host.create_text_node("pad");
        }
        let before = host.dom().clone();
        outer.parse(|| {
            nested.parse(|| {
                assert!(ParserFragment::build(host, root, document, |parser| {
                    parser.start("div", &[]);
                    parser.start("b", &[("class", "indexed")]);
                    parser.text("first");
                    parser.end();
                    for _ in 0..300 {
                        parser.start("i", &[]);
                        parser.end();
                    }
                    let during = parser.snapshot_for_test();
                    let div = during.first_child(root).unwrap();
                    let old_last = during.last_child(div).unwrap();
                    assert_eq!(during.child_ids(div).count(), 301);
                    // No managed allocation, lock or borrow of an edge is
                    // in progress. The staging root owns the open branch.
                    scope.low_memory_notification();
                    parser.text("last");
                    parser.end();
                    let after = parser.snapshot_for_test();
                    let last = after.last_child(div).unwrap();
                    assert_ne!(old_last, last);
                    assert_eq!(after.next_sibling(old_last), Some(last));
                    assert_eq!(after.previous_sibling(last), Some(old_last));
                    assert_eq!(after.parent_node(last), Some(div));
                    assert_eq!(after.text_content(div).as_deref(), Some("firstlast"));
                    assert_eq!(during.last_child(div), Some(old_last));
                    assert_eq!(during.next_sibling(old_last), None);
                    assert_eq!(during.text_content(div).as_deref(), Some("first"));
                }));
            });
            assert_eq!(
                host.dom()
                    .parsed_fragment_children(root)
                    .unwrap()
                    .node_count,
                304
            );
            assert!(ParserFragment::build(host, other, document, |parser| {
                parser.text("outer");
            }));
        });
        let after = host.dom().clone();
        assert_eq!(after.text_content(root).as_deref(), Some("firstlast"));
        assert_eq!(after.text_content(other).as_deref(), Some("outer"));
        assert_eq!(before.first_child(root), None);
        assert_eq!(before.first_child(other), None);
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_unwound_fragment_keeps_its_partial_links_without_completion_metadata() {
    use moli_dom::native::ParserFragment;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: Exclusive scope. No managed pointer enters the panic payload.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let nodes = host.fragment_nodes(document);
        let host = host.dom_host_mut();
        let root = host.create_document_fragment();
        let before = host.dom().clone();
        let result = catch_unwind(AssertUnwindSafe(|| {
            nodes.parse(|| {
                ParserFragment::build(host, root, document, |parser| {
                    parser.start("strong", &[]);
                    parser.text("partial");
                    panic!("test parser interruption");
                })
            })
        }));
        assert!(result.is_err());
        let partial = host.dom().clone();
        let element = partial.first_child(root).unwrap();
        assert_eq!(partial.last_child(root), Some(element));
        assert_eq!(partial.parent_node(element), Some(root));
        assert_eq!(partial.text_content(root).as_deref(), Some("partial"));
        assert!(partial.parsed_fragment_children(root).is_none());
        assert_eq!(before.first_child(root), None);
        Ok(())
    })
    .unwrap();
}

#[test]
fn replacement_scopes_leave_earlier_records_for_reused_children_intact() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(r#"(() => {
            const parent = document.body;
            const child = parent.appendChild(document.createElement("i"));
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList:true,attributes:true});
            parent.removeChild(child);
            parent.id = "first";
            parent.appendChild(child);
            parent.replaceChildren(child);
            parent.innerHTML = "<b></b><span></span>";
            return observer.takeRecords().map(record =>
                record.attributeName || [record.addedNodes.length,record.removedNodes.length].join(":")
            ).join(",");
        })()"#).unwrap(),
        "0:1,id,1:0,1:1,2:1"
    );
}

#[test]
fn replacement_scope_holds_contiguous_additions_until_script_returns() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(r#"(() => {
            const parent = document.body;
            const old = parent.appendChild(document.createElement("i"));
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList:true});
            const script = document.createElement("script");
            let seen;
            globalThis.checkReplacement = () => {
                parent.appendChild(document.createElement("b"));
                seen = observer.takeRecords().length;
            };
            script.textContent = "checkReplacement()";
            parent.replaceChildren(script);
            delete globalThis.checkReplacement;
            const records = observer.takeRecords();
            return [seen,records.length,records[0].removedNodes[0] === old,
                records[0].addedNodes[0] === script,records[0].addedNodes[1] === parent.lastChild].join();
        })()"#).unwrap(),
        "0,1,true,true,true"
    );
}

#[test]
fn replacement_publishes_complete_siblings_before_replace_with_script_runs() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const p = document.body;
            p.innerHTML = "<b></b><i></i><u></u>";
            const [left,old,right] = p.children;
            const observer = new MutationObserver(() => {});
            observer.observe(p, {childList:true});
            const script = document.createElement("script");
            let seen;
            globalThis.inspectReplacement = () => { seen = observer.takeRecords(); };
            script.textContent = "inspectReplacement()";
            old.replaceWith(script);
            delete globalThis.inspectReplacement;
            const record = seen[0];
            return [seen.length,record.previousSibling === left,record.nextSibling === right,
                record.removedNodes[0] === old,record.addedNodes[0] === script,
                observer.takeRecords().length].join();
        })()"#
        )
        .unwrap(),
        "1,true,true,true,true,0"
    );
}

#[test]
fn replacement_flushes_prior_additions_when_reentrant_script_prepends() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(r#"(() => {
            const parent = document.body;
            const old = parent.appendChild(document.createElement("i"));
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList:true});
            const script = document.createElement("script");
            const first = document.createElement("u");
            let seen;
            globalThis.prependChild = () => {
                parent.insertBefore(first,script);
                seen = observer.takeRecords();
            };
            script.textContent = "prependChild()";
            parent.replaceChildren(script);
            delete globalThis.prependChild;
            const records = observer.takeRecords();
            return [seen.length,seen[0].removedNodes[0] === old,seen[0].addedNodes[0] === script,
                records.length,records[0].addedNodes[0] === first,records[0].nextSibling === script].join();
        })()"#).unwrap(),
        "1,true,true,1,true,true"
    );
}

#[test]
fn replacement_keeps_open_batch_after_last_observer_disconnects() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const parent = document.body;
            const old = parent.appendChild(document.createElement("i"));
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList:true});
            const script = document.createElement("script");
            const extra = document.createElement("b");
            globalThis.disconnectAndAppend = () => {
                observer.disconnect();
                parent.appendChild(extra);
            };
            script.textContent = "disconnectAndAppend()";
            parent.replaceChildren(script);
            delete globalThis.disconnectAndAppend;
            parent.appendChild(document.createElement("i"));
            const records = observer.takeRecords();
            return [records.length,records[0].removedNodes[0] === old,
                records[0].addedNodes.length,records[0].addedNodes[0] === script,
                records[0].addedNodes[1] === extra].join();
        })()"#
        )
        .unwrap(),
        "1,true,2,true,true"
    );
}

#[test]
fn replacement_does_not_suppress_first_child_list_observer_in_script() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const parent = document.body;
            parent.appendChild(document.createElement("i"));
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {attributes:true});
            const script = document.createElement("script");
            const extra = document.createElement("b");
            let inside;
            globalThis.observeAndAppend = () => {
                observer.observe(parent, {childList:true});
                parent.appendChild(extra);
                inside = observer.takeRecords();
            };
            script.textContent = "observeAndAppend()";
            parent.replaceChildren(script);
            delete globalThis.observeAndAppend;
            return [inside.length,inside[0].addedNodes[0] === extra,
                inside[0].previousSibling === script,observer.takeRecords().length].join();
        })()"#
        )
        .unwrap(),
        "1,true,true,0"
    );
}

#[test]
fn replacement_keeps_child_list_history_after_disconnection_and_adoption() {
    for (setup, expected) in [
        ("observer.observe(other, config)", "0,0"),
        ("observer.observe(root, config)", "1,0"),
        (
            "observer.observe(root, config); document.adoptNode(outer)",
            "0,0",
        ),
        (
            "observer.observe(root, config); parent.appendChild(outer)",
            "0,0",
        ),
        (
            "observer.observe(root, config); document.importNode(outer,true)",
            "1,0",
        ),
    ] {
        let mut vm = detached_vm();
        let source = r#"(() => {
            const parent = document.body;
            const other = document.createElement("i");
            const foreign = document.implementation.createHTMLDocument("other");
            const outer = foreign.createElement("div");
            const root = outer.appendChild(foreign.createElement("span"));
            const observer = new MutationObserver(() => {});
            const config = {childList:true};
            SETUP;
            observer.disconnect();
            let inside;
            globalThis.observeDuringReplace = () => {
                observer.observe(parent,config);
                parent.appendChild(other);
                inside=observer.takeRecords().length;
            };
            const script=document.createElement("script");
            script.textContent="observeDuringReplace()";
            parent.replaceChildren(script);
            delete globalThis.observeDuringReplace;
            return [inside,observer.takeRecords().length].join();
        })()"#
            .replace("SETUP", setup);
        assert_eq!(vm.eval(&source).unwrap(), expected, "{setup}");
    }
}

#[test]
fn windowless_html_parser_results_live_as_long_as_their_descendants() {
    let mut vm = detached_vm();
    vm.eval("void document.body; void DOMParser.prototype")
        .unwrap();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
        const parser = new DOMParser();
        globalThis.refs = [];
        globalThis.leaves = [];
        // Exercise both eager and lazy native import through each entry point.
        for (const parse of [
            html => parser.parseFromString(html, "text/html"),
            html => Document.parseHTMLUnsafe(html),
        ]) {
            for (const n of [1, 512]) {
                const d = parse("<!doctype html><title>kept</title><section>" +
                    "<i>ok</i>".repeat(n) + "</section>");
                d.marker = n;
                const leaf = d.body.firstChild.lastChild;
                Object.defineProperty(leaf, "marker", { value: 42 });
                refs.push(new WeakRef(d), new WeakRef(leaf));
                leaves.push(leaf);
            }
        }
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"leaves.every((leaf, index) => {
        const d = leaf.ownerDocument;
        return d === refs[2*index].deref() && leaf === refs[2*index+1].deref() &&
            d.title === "kept" && d.defaultView === null && leaf.marker === 42 &&
            leaf.textContent === "ok" && leaf.parentNode.childNodes.length === d.marker;
    })"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("leaves = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(ref => !ref.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn html_parser_materializes_the_same_element_interface_for_small_and_large_trees() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const parser = new DOMParser();
        globalThis.held = [1, 512].map(n => {
            const d = parser.parseFromString("<section>" +
                "<i data-x='ok'>item</i>".repeat(n) + "</section>", "text/html");
            const item = d.body.firstChild.lastChild;
            item.marker = 42;
            item.id = "selected";
            return item;
        });
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"held.every(item =>
        item.marker === 42 && Object.hasOwn(item, "marker") &&
        item.ownerDocument.getElementById("selected") === item &&
        item.parentNode.lastChild === item && item.getAttribute("data-x") === "ok" &&
        item instanceof HTMLElement && item.textContent === "item"
    )"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn windowless_parser_preserves_script_start_state_after_clone_and_adoption() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
        globalThis.executions = 0;
        const parser = new DOMParser();
        const changes = [];
        for (const parse of [
            html => parser.parseFromString(html, "text/html"),
            html => Document.parseHTMLUnsafe(html),
        ]) {
            const d = parse("<body><script>/* classic */</script>" +
                "<script src=''></script><script></script>" +
                "<script type='application/json'>{}</script>" +
                "<template><script>/* inert */</script></template>");
            const scripts = Array.from(d.getElementsByTagName("script"));
            const classic = scripts[0];
            for (const el of [classic.cloneNode(true), document.importNode(classic, true),
                    ...scripts, d.body.lastChild.content.firstChild, d.createElement("script")]) {
                el.remove();
                el.removeAttribute("src");
                el.type = "text/javascript";
                el.textContent = "globalThis.executions++";
                const before = executions;
                document.body.appendChild(el);
                changes.push(executions - before);
                el.remove();
            }
        }
        return changes.join();
    })()"#
        )
        .unwrap(),
        "0,0,0,0,1,1,1,1,0,0,0,0,1,1,1,1"
    );
}

#[test]
fn oilpan_fragment_children_do_not_number_filtered_text() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const box = document.createElement("div");
            box.innerHTML = "<article>lead<span></span>gap<b></b>end</article>";
            globalThis.elements = box.firstChild.children;
            globalThis.nodes = box.firstChild.childNodes;
        })()"#,
    )
    .unwrap();
    let pending = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test().1;
    assert!(pending(&vm) >= 5);
    // Requesting the collection can publish its owner. Counting and
    // wrapping the children still leaves all five child IDs unissued.
    assert_eq!(
        vm.eval("elements.length === 2 && elements[0] === nodes[1] && elements[1] === nodes[3]")
            .unwrap(),
        "true"
    );
    assert_eq!(pending(&vm), 5);
    // A named lookup materializes the element handles. The filtered text
    // siblings must stay on their owner's traced edges until requested by ID.
    assert_eq!(
        vm.eval("elements.namedItem('missing') === null").unwrap(),
        "true"
    );
    assert_eq!(pending(&vm), 3);
    collect_at_boundary(&mut vm);
    assert_eq!(pending(&vm), 3);
    assert_eq!(
        vm.eval(
            "nodes.length === 5 && nodes[0].data + nodes[2].data + nodes[4].data === 'leadgapend'"
        )
        .unwrap(),
        "true"
    );
    // Indexed property queries resolve the actual handles, including text.
    assert_eq!(
        vm.eval("0 in nodes && 2 in nodes && 4 in nodes").unwrap(),
        "true"
    );
    assert_eq!(pending(&vm), 0);
}

#[test]
fn parsed_fragment_transfer_updates_ranges_without_numbering_unrelated_descendants() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            globalThis.context = document.createElement("div");
            globalThis.creator = document.createRange();
            creator.selectNodeContents(context);
            const rows = "<li><b>one</b><i>two</i></li>".repeat(8);
            globalThis.transfers = [rows, "<ul>" + rows + "</ul>"].map(html => ({
                fragment: creator.createContextualFragment(html),
                target: document.createElement("div")
            }));
        })()"#,
    )
    .unwrap();
    let pending = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test().1;
    let before = pending(&vm);
    assert!(before > 0);
    vm.eval("for (const {target, fragment} of transfers) target.appendChild(fragment); void 0;")
        .unwrap();
    assert_eq!(pending(&vm), before);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                if (!creator.collapsed || creator.startContainer !== context ||
                    !transfers.every(({fragment, target}) =>
                        !fragment.firstChild && target.textContent === "onetwo".repeat(8)))
                    return false;
                // A range inside the parsed subtree must still follow the removal.
                const fragment = creator.createContextualFragment("<ul><li><b>one</b></li></ul>");
                const text = fragment.firstChild.firstChild.firstChild.firstChild;
                const inside = document.createRange();
                inside.selectNodeContents(text);
                transfers[0].target.appendChild(fragment);
                return inside.collapsed && inside.startContainer === fragment &&
                    inside.startOffset === 0 && transfers[0].target.contains(text);
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_fragment_retains_reciprocal_links_from_one_new_text_wrapper() {
    let mut vm = detached_vm();
    // Keep only the wrapper for a Text whose parent was appended after a
    // numbered sibling. The two neighbouring elements have no attributes.
    vm.eval(
        r#"
        globalThis.kept = (() => {
            const box = document.createElement("div");
            box.innerHTML = '<li><i>a</i><b class="named">b</b><i>c</i>d</li>'.repeat(271);
            return box.lastChild.lastChild.previousSibling.firstChild;
        })();
        void 0
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let result = vm
        .eval(
            r#"
        (() => {
            const item = kept.parentNode;
            const row = item.parentNode;
            const box = row.parentNode;
            if (kept.data !== "c" || item.firstChild !== kept || item.lastChild !== kept ||
                item.previousSibling.className !== "named" || item.nextSibling.data !== "d" ||
                row !== box.lastChild || row.nextSibling !== null) return "retention";
            let count = 0;
            let next = null;
            for (let li = row; li; li = li.previousSibling) {
                if (li.parentNode !== box || li.nextSibling !== next ||
                    li.ownerDocument !== document || li.textContent !== "abcd") return "row";
                let previous = null;
                for (let child = li.firstChild; child; child = child.nextSibling) {
                    if (child.ownerDocument !== document || child.parentNode !== li ||
                        child.previousSibling !== previous) return "child";
                    previous = child;
                }
                if (li.lastChild !== previous) return "end";
                next = li;
                ++count;
            }
            if (count !== 271 || box.firstChild !== next) return "start";
            row.insertBefore(item, row.firstChild);
            return row.firstChild === item && item.previousSibling === null &&
                row.textContent === "cabd" && kept.ownerDocument === document;
        })()
        "#,
        )
        .unwrap();
    assert_eq!(result, "true");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("kept.parentNode.nextSibling.textContent").unwrap(),
        "a"
    );
}

#[test]
fn connected_initial_html_numbers_only_the_new_nodes_and_keeps_live_views() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"
            globalThis.list = document.body.appendChild(document.createElement("ul"));
            globalThis.rows = list.children;
            globalThis.names = document.getElementsByTagName("li");
            rows.length === 0 && names.length === 0 && list.childNodes.length === 0
            "#,
        )
        .unwrap(),
        "true"
    );
    let before = vm._context_host.borrow().dom_host().dom().clone();
    let parent = before
        .nodes()
        .find(|node| node.is_html_element_named("ul"))
        .unwrap()
        .id();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let (issued, pending, late) = counts(&vm);
    vm.eval(r#"list.innerHTML = "<li><b>one</b><i>two</i></li>".repeat(513);"#)
        .unwrap();
    // Five nodes per row, across several pages. No staging DocumentFragment.
    assert_eq!(counts(&vm), (issued + 513 * 5, pending, late));
    assert!(before.first_child(parent).is_none());
    let initial_count = |vm: &ScriptVm| {
        vm._context_host
            .borrow()
            .dom_host()
            .initial_child_count_for_test(parent)
    };
    assert_eq!(initial_count(&vm), Some(513 * 5));
    assert_eq!(
        vm.eval(
            r#"
            globalThis.held = rows[256].lastChild.firstChild;
            held.marker = 42;
            rows.length === 513 && names.length === 513 && list.childNodes.length === 513 &&
                names[256] === rows[256] && held.isConnected && held.getRootNode() === document
            "#,
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            list.replaceChildren();
            !held.isConnected && held.parentNode.parentNode.textContent === "onetwo" &&
                rows.length === 0 && names.length === 0
            "#,
        )
        .unwrap(),
        "true"
    );
    assert_eq!(initial_count(&vm), None);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            list.appendChild(held.parentNode.parentNode);
            names[0] === rows[0] && held === list.firstChild.lastChild.firstChild &&
                held.isConnected && held.marker === 42
            "#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn connected_initial_html_clear_tracks_the_current_subtree_only() {
    let mut vm = detached_vm();
    let result = vm.eval(
        r#"
        (() => {
            const box = document.body.appendChild(document.createElement("section"));
            const other = document.body.appendChild(document.createElement("div"));
            other.innerHTML = "<p>one</p><p>two</p>";
            const markup = "<span><b>a</b></span>middle<i>end</i>";
            box.innerHTML = markup;
            const roots = Array.from(box.childNodes);
            const held = roots[0].firstChild.firstChild;
            const observer = new MutationObserver(() => {});
            observer.observe(box, {childList: true});
            box.replaceChildren();
            const records = observer.takeRecords();
            observer.disconnect();
            if (records.length !== 1 || records[0].removedNodes.length !== 3 ||
                roots.some((n, i) => n !== records[0].removedNodes[i] || n.isConnected || n.parentNode) ||
                held.isConnected || held.getRootNode() !== roots[0] ||
                held.ownerDocument !== document) return "observed";

            box.innerHTML = markup;
            const kept = box.firstChild.firstChild;
            other.replaceChildren();
            if (!kept.isConnected) return "other parent";
            box.firstChild.remove();
            if (kept.isConnected || !box.lastChild.firstChild.isConnected) return "partial";
            box.replaceChildren();

            box.innerHTML = markup;
            const moved = other.appendChild(box.firstChild.firstChild);
            const added = box.firstChild.appendChild(document.createElement("u"));
            const oldText = box.lastChild.firstChild;
            box.innerHTML = "";
            if (!moved.isConnected || !moved.firstChild.isConnected ||
                added.isConnected || oldText.isConnected) return "edited";
            return "ok";
        })()
        "#,
    ).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn connected_initial_html_invalidates_structural_styles_and_inherits_color() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
            (() => {
                const box = document.body.appendChild(document.createElement("section"));
                const sheet = document.head.appendChild(document.createElement("style"));
                sheet.textContent = "section:empty {color: red} section:not(:empty) {color: blue}" +
                    "section > span:nth-child(2) {color: green}";
                const color = node => getComputedStyle(node).color;
                if (color(box) !== "rgb(255, 0, 0)") return "initial";
                box.innerHTML = "<span>first</span><span><b>second</b></span>";
                if (color(box) !== "rgb(0, 0, 255)") return "parent";
                if (color(box.firstChild) !== color(box)) return "inherited";
                if (color(box.lastChild.firstChild) !== "rgb(0, 128, 0)") return "nested";
                box.replaceChildren();
                return color(box);
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "rgb(255, 0, 0)");
}

#[test]
fn connected_initial_html_preserves_observed_additions_and_form_association() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
            (() => {
                const form = document.body.appendChild(document.createElement("form"));
                const box = form.appendChild(document.createElement("div"));
                box.innerHTML = "<span>first</span><output>result</output>";
                if (box.lastChild.form !== form) return "form";
                const watched = document.body.appendChild(document.createElement("div"));
                const observer = new MutationObserver(() => {});
                observer.observe(document.body, { childList: true, subtree: true });
                watched.innerHTML = "<b>one</b>two<i>three</i>";
                const records = observer.takeRecords();
                if (records.length !== 1 || records[0].target !== watched ||
                    records[0].removedNodes.length || records[0].addedNodes.length !== 3 ||
                    records[0].addedNodes[1] !== watched.childNodes[1]) return "observed";
                return "ok";
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn initial_html_children_invalidate_negative_namespace_queries_without_issuing_ids() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.box = document.createElement("div");
        globalThis.byName = name => box.getElementsByTagNameNS(box.namespaceURI, name);
        // Populate the shared name scan without materializing q or abbr.
        void byName("missing").length;
        "#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let (issued, pending, late) = counts(&vm);
    vm.eval(r#"box.innerHTML = "<q><abbr>1</abbr></q><q>2</q>";"#)
        .unwrap();
    assert_eq!(counts(&vm), (issued, pending + 5, late));
    assert_eq!(
        vm.eval(
            r#"(() => {
                const rows = byName("q");
                const nested = byName("abbr");
                return rows.length === 2 && nested.length === 1 &&
                    rows[0].firstChild === nested[0] && rows[1].textContent === "2";
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn initial_html_children_refresh_cached_views_ranges_and_iterators() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
          const parent = document.createElement("div");
          const children = parent.children;
          const nodes = parent.childNodes;
          if (children.length || nodes.length) return "initial";

          const range = document.createRange();
          range.selectNodeContents(parent);
          const it = document.createNodeIterator(parent);
          if (it.nextNode() !== parent) return "iterator-root";

          const text = "café π 🐈";
          parent.innerHTML = "lead<span>a &amp; b</span><ul><li><b>" + text +
                             "</b></li><li>second</li></ul>tail";
          if (parent.getRootNode() !== parent || parent.isConnected ||
              parent.matches(":empty") || parent.ownerDocument !== document) return "state";
          if (!range.collapsed || range.startOffset || range.endOffset) return "range";
          if (children !== parent.children || nodes !== parent.childNodes ||
              nodes.length !== 4 || children.length !== 2) return "views";
          if (it.nextNode() !== nodes[0] || it.nextNode() !== children[0]) return "iterator";

          const list = parent.querySelectorAll("li");
          const first = list.item(0);
          const held = first.firstChild.firstChild;
          if (list.length !== 2 || held.data !== text ||
              children[0].textContent !== "a & b") return "text";
          const obs = new MutationObserver(() => {});
          obs.observe(parent, {childList: true, subtree: true, characterData: true});
          parent.insertBefore(list[1], children[0]);
          held.appendData("?");
          const records = obs.takeRecords();
          if (records.length !== 3 || records[0].removedNodes[0] !== list[1] ||
              records[1].target !== parent || records[2].target !== held) return "records";

          parent.innerHTML = "<b>reset</b><i>end</i>";
          const swap = obs.takeRecords();
          if (swap.length !== 1 || swap[0].addedNodes.length !== 2 ||
              swap[0].removedNodes.length !== 5) return "replace";
          obs.disconnect();
          if (list.length !== 2 || children.length !== 2 || children[0].tagName !== "B" ||
              held.parentNode.parentNode !== first) return "identity";
          return "ok";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn initial_html_supports_adoption_and_publishes_observed_additions() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
          const parent = document.createElement("div");
          parent.innerHTML = "<span><b>left</b></span><output>other</output>";
          const old = parent.firstElementChild;
          const other = document.implementation.createHTMLDocument();
          other.body.appendChild(parent);
          if (old.ownerDocument !== other || old.firstChild.ownerDocument !== other ||
              other.querySelector("span") !== old) return "adopt";
          document.body.appendChild(parent);
          if (!old.isConnected || old.ownerDocument !== document) return "connect";
          parent.remove();

          const obs = new MutationObserver(() => {});
          const watched = document.createElement("div");
          obs.observe(watched, {childList: true});
          watched.innerHTML = "<b>first</b><span>second</span>";
          const change = obs.takeRecords();
          if (change.length !== 1 || change[0].addedNodes.length !== 2 ||
              change[0].addedNodes[1] !== watched.lastChild) return "observed";
          obs.disconnect();
          return "ok";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn initial_html_publishes_only_the_container_until_a_numeric_consumer_runs() {
    let mut vm = detached_vm();
    vm.eval(r#"globalThis.host = document.createElement("section"); void host.children.length;"#)
        .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let (issued, pending, late) = counts(&vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        host.innerHTML = "<article><b>1</b><i>2</i></article>".repeat(100);
        globalThis.first = host.firstChild;
        globalThis.last = host.lastChild;
        last.state = 5;
        return first.parentNode === host && first.textContent === "12" && last.state === 5;
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), (issued, pending + 500, late));
    collect_at_boundary(&mut vm);
    assert_eq!(counts(&vm), (issued, pending + 500, late));
    assert_eq!(
        vm.eval(
            r#"host.firstChild === first && host.lastChild === last &&
        host.children.length === 100 && last.state === 5"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r##"(() => {
        const old = host.firstChild;
        host.innerHTML = "<div id='numbered'><span>hi</span></div>";
        const copy = host.cloneNode(true);
        return !old.parentNode && host.querySelector("#numbered").textContent === "hi" &&
          copy.isEqualNode(host) && copy.firstChild !== host.firstChild && last.state === 5;
    })()"##
        )
        .unwrap(),
        "true"
    );
}
