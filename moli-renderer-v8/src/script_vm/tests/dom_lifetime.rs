use super::*;
use crate::native_bridge::build_static_handle_node_list_wrapper;
use std::sync::Arc;

#[test]
fn static_node_list_owns_the_original_snapshot_until_gc_or_shutdown() {
    for collect in [true, false] {
        let weak = {
            let mut vm = new_parsed_test_vm(
                "https://snapshot.test/",
                "<!doctype html><body><span></span></body>",
            );
            let weak = vm
                .with_default_context_scope_and_checkpoint_for_test(|scope, host| {
                    let body = unsafe { &*host }.dom_host().document_body_handle().unwrap();
                    let document = unsafe { &*host }.dom_host().document_handle();
                    let nodes: Arc<[DomHandle]> = Arc::from([body, document]);
                    let weak = Arc::downgrade(&nodes);
                    let runtime =
                        crate::common_runtime::CommonRuntimeState::from_scope(scope).unwrap();
                    let before = runtime.finalizer_count();
                    let one: Arc<[DomHandle]> = Arc::from([body]);
                    let single = build_static_handle_node_list_wrapper(scope, host, Some(&one));
                    assert_eq!(Arc::strong_count(&one), 1);
                    let empty = build_static_handle_node_list_wrapper(scope, host, None);
                    assert_ne!(single, empty);
                    assert_eq!(runtime.finalizer_count(), before);
                    let list = build_static_handle_node_list_wrapper(scope, host, Some(&nodes));
                    drop(nodes);
                    assert_eq!(runtime.finalizer_count(), before + 1);
                    assert_ne!(list, empty);
                    assert_eq!(weak.strong_count(), 1);
                    let global = scope.get_current_context().global(scope);
                    let name = crate::util::v8str(scope, "saved");
                    assert_eq!(global.set(scope, name.into(), list.into()), Some(true));
                    Ok(weak)
                })
                .unwrap();
            vm.collect_renderer_document_isolate_garbage().unwrap();
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(
                vm.eval("saved.item(0) === document.body && saved[1] === document")
                    .unwrap(),
                "true"
            );
            if collect {
                vm.eval("saved = null").unwrap();
                vm.collect_renderer_document_isolate_garbage().unwrap();
                assert!(
                    weak.upgrade().is_none(),
                    "GC must release the backing slice"
                );
            }
            weak
        };
        assert!(
            weak.upgrade().is_none(),
            "isolate teardown must release the backing slice"
        );
    }
}

#[test]
fn unread_snapshot_keeps_removed_nodes_across_collection_and_reattachment() {
    let mut vm = new_parsed_test_vm("https://snapshot.test/", "<!doctype html><body></body>");
    vm.eval(
        r#"(() => {
        const observer = new MutationObserver(() => {});
        const tree = document.createElement("section");
        const node = document.createElement("span");
        tree.appendChild(node);
        node.tag = 37;
        document.body.append(tree, document.createElement("b"));
        observer.observe(document.body, {childList:true});
        document.body.replaceChildren();
        globalThis.list = observer.takeRecords()[0].removedNodes;
        observer.disconnect();
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const node = list.item(0);
        document.body.appendChild(node);
        return node === list[0] && node === document.body.firstChild &&
            node.firstChild.tag === 37 && list.length === 2 &&
            list[1].localName === "b" && list.item(2) === null;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

fn detached_vm() -> StandaloneScriptVmHarness {
    new_parsed_test_vm("https://detached.test/", "<!doctype html><body></body>")
}

#[test]
fn detached_leaf_gc_reclaims_wrappers_payloads_and_native_slots() {
    let mut vm = detached_vm();
    vm.eval("globalThis.probes = []; void document.body")
        .unwrap();
    let counts = |vm: &ScriptVm| {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        (dom.len(), dom.nodes().len())
    };
    let base = counts(&vm);
    for batch in 1..=3 {
        vm.eval(
            r#"(() => {
            for (let i = 0; i < 300; i++) {
                const node = document.createElement("div");
                node.payload = {i};
                switch (i % 3) {
                    case 0: break;
                    case 1: document.body.append(node); node.remove(); break;
                    case 2: document.body.appendChild(node); document.body.removeChild(node); break;
                }
                probes.push(new WeakRef(node), new WeakRef(node.payload));
            }
        })()"#,
        )
        .unwrap();
        assert_eq!(counts(&vm).1, base.1 + 300);
        vm.collect_renderer_document_isolate_garbage().unwrap();
        assert_eq!(
            vm.eval("probes.filter(r => r.deref() !== undefined).length")
                .unwrap(),
            "0"
        );
        assert_eq!(counts(&vm), (base.0 + batch * 300, base.1));
    }
}

#[test]
fn detached_leaf_recovers_identity_before_publishing_to_native_owners() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.saved = document.createElement('div');
        saved.marker = 23;
        globalThis.ref = new WeakRef(saved);
        globalThis.other = document.createElement('b');
        other.marker = 42;"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.eval(
        r#"document.body.appendChild(saved);
        globalThis.range = new Range();
        range.setStart(other, 0);
        saved = other = null;"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"document.body.firstChild === ref.deref() &&
        document.body.firstChild.marker === 23 && range.startContainer.marker === 42"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn detached_leaf_gc_reconsiders_children_removed_after_a_collection() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const x = document.createElement('div');
        x.marker = 7;
        globalThis.weak = new WeakRef(x);
        document.body.append(x);
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(vm.eval("weak.deref().marker").unwrap(), "7");
    vm.eval("weak.deref().remove()").unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(vm.eval("weak.deref() === undefined").unwrap(), "true");
}

#[test]
fn detached_leaf_gc_keeps_unread_singleton_and_subtree_identity() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const mo = new MutationObserver(() => {});
        const leaf = document.createElement("span");
        leaf.x = 73;
        document.body.append(leaf);
        mo.observe(document.body, {childList:true});
        leaf.remove();
        globalThis.list = mo.takeRecords()[0].removedNodes;
        mo.disconnect();
        const p = document.createElement('div');
        globalThis.child = document.createElement('i');
        p.marker = 42;
        p.appendChild(child);
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval("list[0].x === 73 && child.parentNode.marker === 42")
            .unwrap(),
        "true"
    );
}

#[test]
fn detached_leaf_owner_maintenance_observes_a_later_gc_and_keeps_snapshots() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const e = document.createElement('i');
        globalThis.ref = new WeakRef(e);
        globalThis.saved = document.createElement('b');
        saved.marker = 17;
    })()"#,
    )
    .unwrap();
    let snapshot = vm._context_host.borrow().dom_host().dom().clone();
    let removed = DomHandle::new(snapshot.len() - 2);
    let now = std::time::Instant::now();
    vm.maintain_renderer_document_isolate_memory_pressure(now);
    vm.eval("document.body.append(saved); saved = null;")
        .unwrap();
    // Simulate the isolate collecting after the maintenance task returned.
    // No DOM sweep runs inside this low-memory notification.
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            isolate.low_memory_notification();
        });
    vm.maintain_renderer_document_isolate_memory_pressure(now + std::time::Duration::from_secs(4));
    assert_eq!(
        vm.eval("ref.deref() === undefined && document.body.firstChild.marker === 17")
            .unwrap(),
        "true"
    );
    assert!(vm._context_host.borrow().dom_host().node(removed).is_none());
    assert!(snapshot.node(removed).is_some());
}

#[test]
fn detached_leaf_gc_preserves_unobserved_member_of_large_static_query() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const root = document.createElement('section');
        root.innerHTML = '<i></i>'.repeat(1000);
        const last = document.createElement('i');
        last.tag = 39;
        root.appendChild(last);
        globalThis.list = root.querySelectorAll('i');
        last.remove();
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval("list.length === 1001 && list[1000].tag === 39")
            .unwrap(),
        "true"
    );
}

fn live_nodes(vm: &ScriptVm) -> usize {
    vm._context_host.borrow().dom_host().dom().nodes().len()
}

#[test]
fn detached_subtree_keeps_the_whole_tree_until_the_last_wrapper_dies() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.refs = [];
        for (let i = 0; i < 40; ++i) {
            const root = document.createElement('div');
            const parent = document.createElement('section');
            const leaf = document.createElement('span');
            const sibling = document.createElement('b');
            parent.appendChild(leaf);
            root.append(parent, sibling);
            root.mark = {i};
            sibling.mark = 42;
            for (const n of [root, parent, leaf, sibling, root.mark]) refs.push(new WeakRef(n));
            if (!i) globalThis.keep = leaf;
        }
    })()"#,
    )
    .unwrap();
    let snapshot = vm._context_host.borrow().dom_host().dom().clone();
    // Variadic append also creates a temporary DocumentFragment. Count
    // exactly the four elements per tree independently of those records.
    let before = snapshot.nodes().len();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(live_nodes(&vm), before - 39 * 4);
    assert_eq!(
        vm.eval(
            r#"
        refs.filter(w => w.deref()).length === 5 &&
        keep.parentNode === refs[1].deref() &&
        keep.parentNode.parentNode === refs[0].deref() &&
        keep.parentNode.nextSibling === refs[3].deref() &&
        keep.parentNode.nextSibling.mark === 42 &&
        keep.parentNode.parentNode.mark === refs[4].deref()"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("keep = null").unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(vm.eval("refs.every(w => !w.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), before - 40 * 4);
    assert_eq!(snapshot.nodes().len(), before);
}

#[test]
fn detached_subtree_moves_pin_and_repartition_the_wrappers() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.one = document.createElement('div');
        globalThis.two = document.createElement('p');
        globalThis.child = document.createElement('i');
        const b = document.createElement('b');
        const s = document.createElement('span');
        one.appendChild(b);
        one.appendChild(child);
        two.appendChild(s);
        child.tag = 12;
        b.tag = 34;
        s.tag = 56;
        globalThis.refs = [one,b,two,s,child].map(x => new WeakRef(x));
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.eval("two.appendChild(child); one = two = null;")
        .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"!refs[0].deref() && !refs[1].deref() &&
        child.parentNode === refs[2].deref() && child.previousSibling.tag === 56"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("child.remove(); document.body.appendChild(child); child = null;")
        .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval("!refs[2].deref() && !refs[3].deref() && document.body.firstChild.tag === 12")
            .unwrap(),
        "true"
    );
}

#[test]
fn detached_subtree_spans_unwrapped_parser_elements() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        document.body.innerHTML = '<div><p><span></span></p><i></i><b></b></div>'.repeat(10);
        const nodes = document.body.querySelectorAll('span,b');
        globalThis.refs = Array.from(nodes, (n, i) => {
            n.mark = i;
            return new WeakRef(n);
        });
        globalThis.keep = nodes[0];
        document.body.replaceChildren();
    })()"#,
    )
    .unwrap();
    let before = live_nodes(&vm);
    // The static query may need a GC of its own before the owner can proceed.
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(live_nodes(&vm), before - 45);
    assert_eq!(
        vm.eval(
            r#"refs.filter(w => w.deref()).length === 2 &&
        keep.parentNode.parentNode.lastChild === refs[1].deref() &&
        keep.parentNode.parentNode.lastChild.mark === 1"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("keep = null").unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(live_nodes(&vm), before - 50);
}

#[test]
fn detached_subtree_recovers_roots_before_native_publication() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const root = document.createElement('div');
        globalThis.child = document.createElement('span');
        const other = document.createElement('b');
        other.marker = 27;
        root.appendChild(child);
        root.appendChild(other);
        globalThis.previous = new WeakRef(other);
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.eval(
        r#"globalThis.range = new Range();
        range.setStart(child, 0);
        child = null;"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"range.startContainer.nextSibling === previous.deref() &&
        previous.deref().marker === 27"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn detached_subtree_preserves_unwrapped_snapshot_member() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        document.body.innerHTML = '<div><b></b><i></i><span></span></div>';
        globalThis.unread = document.body.querySelectorAll('i');
        const els = document.body.querySelectorAll('b,span');
        els[0].marker = 11;
        els[1].marker = 12;
        globalThis.left = new WeakRef(els[0]);
        document.body.replaceChildren();
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(
        vm.eval(
            r#"unread[0].previousSibling === left.deref() &&
        unread[0].previousSibling.marker === 11 && unread[0].nextSibling.marker === 12"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn detached_subtree_collection_observes_subsequent_gc_without_explicit_pressure() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const root = document.createElement('p');
        const leaf = document.createElement('i');
        root.appendChild(leaf);
        globalThis.dead = [new WeakRef(root), new WeakRef(leaf)];
    })()"#,
    )
    .unwrap();
    let before = live_nodes(&vm);
    let now = std::time::Instant::now();
    vm.maintain_renderer_document_isolate_memory_pressure(now);
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            isolate.low_memory_notification();
        });
    assert_eq!(live_nodes(&vm), before);
    vm.maintain_renderer_document_isolate_memory_pressure(now + std::time::Duration::from_secs(4));
    assert_eq!(vm.eval("dead.every(r => !r.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), before - 2);
}

#[test]
fn detached_subtree_skips_oversized_or_ineligible_trees_as_a_unit() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const large = document.createElement('div');
        for (let i=0; i<256; i++) large.appendChild(document.createElement('b'));
        const blocked = document.createElement('section');
        const listener = document.createElement('i');
        listener.addEventListener('click', () => {});
        blocked.appendChild(listener);
        blocked.appendChild(document.createElement('p'));
        const eligible = document.createElement('section');
        eligible.appendChild(document.createElement('i'));
        globalThis.refs = [large, blocked, eligible].map(x => new WeakRef(x));
    })()"#,
    )
    .unwrap();
    let before = live_nodes(&vm);
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(live_nodes(&vm), before - 2);
    assert_eq!(
        vm.eval("refs.map(r => !!r.deref()).join()").unwrap(),
        "true,true,false"
    );
}

#[test]
fn detached_subtree_restores_canonical_wrappers_before_world_installation() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.root = document.createElement('section');
        const child = document.createElement('i');
        child.mark = 68;
        root.appendChild(child);
        globalThis.childRef = new WeakRef(child);
    })()"#,
    )
    .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    vm.create_isolated_world("detached-tree", false).unwrap();
    vm.eval("document.body.appendChild(root); root = null")
        .unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(vm.eval("document.body.firstChild.firstChild === childRef.deref() && childRef.deref().mark === 68").unwrap(),"true");
}
