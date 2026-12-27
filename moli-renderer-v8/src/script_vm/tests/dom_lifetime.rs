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
