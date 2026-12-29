mod collections;
mod eligibility;
mod fragments;
mod inert;
mod inline;
mod observers;
mod retirement;
mod selectors;
mod text;
mod worlds;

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

// RequestGarbageCollectionForTesting requires --expose-gc. Only enable it
// when a lifetime test initializes V8. If another test in this process has
// already initialized V8, keep its flags and use the normal pressure hook.
static PRECISE_GC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn collect_at_boundary(vm: &mut ScriptVm) {
    if PRECISE_GC.get() == Some(&true) {
        vm.renderer_document_isolate
            .with_renderer_document_isolate_mut(|isolate| {
                crate::native_bridge::PageScriptHost::collect_detached_elements(
                    &vm._context_host,
                    isolate,
                    crate::native_bridge::DomGcTrigger::Explicit,
                    |isolate| {
                        if let Some(heap) = isolate.get_cpp_heap() {
                            // SAFETY: called only between turns in quiescent test VMs.
                            // All scopes and DOM borrows have ended. Native owners
                            // have been published by collect_detached_elements. No
                            // live node depends on the stack. A conservative scan
                            // can retain the last edited node via a stale slot.
                            unsafe {
                                heap.collect_garbage_for_testing(
                                    v8::cppgc::EmbedderStackState::NoHeapPointers,
                                );
                            }
                        }
                    },
                );
            });
    }
    // Exercise the normal memory-pressure and retirement path too.
    vm.collect_renderer_document_isolate_garbage().unwrap();
}

impl ScriptVm {
    pub(crate) fn initialize_for_dom_lifetime_tests() {
        PRECISE_GC.get_or_init(|| {
            let mut enabled = false;
            moli_v8_test_util::ensure_v8_with_flags_and_platform(
                Some(crate::v8_platform::initialization_flags()),
                || {
                    v8::V8::set_flags_from_string("--expose-gc");
                    enabled = true;
                    crate::v8_platform::create_platform()
                },
            );
            enabled
        });
    }

    pub(crate) fn collect_at_turn_boundary_for_test(&mut self) {
        collect_at_boundary(self);
    }
}

fn detached_vm() -> StandaloneScriptVmHarness {
    ScriptVm::initialize_for_dom_lifetime_tests();
    new_parsed_test_vm("https://detached.test/", "<!doctype html><body></body>")
}

#[test]
fn collection_after_teardown_runs_v8_without_reinstalling_the_node_heap() {
    use crate::native_bridge::{DomGcTrigger, PageScriptHost};

    let mut vm = detached_vm();
    vm.eval(
        "globalThis.root = document.createElement('div'); \
         root.appendChild(document.createElement('i')); void 0",
    )
    .unwrap();
    vm.close_page_context_resources_for_context_teardown();
    let before = live_nodes(&vm);
    for trigger in [DomGcTrigger::Explicit, DomGcTrigger::Scheduled] {
        vm.renderer_document_isolate
            .with_renderer_document_isolate_mut(|isolate| {
                PageScriptHost::collect_detached_elements(
                    &vm._context_host,
                    isolate,
                    trigger,
                    |isolate| {
                        assert!(!vm._context_host.borrow().dom_host().has_node_heap());
                        isolate.low_memory_notification();
                    },
                );
            });
        assert!(!vm._context_host.borrow().dom_host().has_node_heap());
        assert_eq!(live_nodes(&vm), before);
    }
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
        collect_at_boundary(&mut vm);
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
    collect_at_boundary(&mut vm);
    vm.eval(
        r#"document.body.appendChild(saved);
        globalThis.range = new Range();
        range.setStart(other, 0);
        saved = other = null;"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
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
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("weak.deref().marker").unwrap(), "7");
    vm.eval("weak.deref().remove()").unwrap();
    collect_at_boundary(&mut vm);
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
    collect_at_boundary(&mut vm);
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
    // Page state is published after inspector dispatch and before its
    // asynchronous collection. Neither observation should repin every ID.
    let published = {
        let owner = vm._context_host.borrow();
        let dom = owner.dom_host().dom();
        assert_eq!(owner.dom_host().element_handle_by_id("missing"), None);
        assert!(
            owner
                .dom_host()
                .html_elements_by_local_name_in_document_tree_order(
                    dom.document_node_id(),
                    "iframe"
                )
                .is_empty()
        );
        assert_eq!(dom.count_html_elements(&["iframe", "frame"]), 0);
        assert_eq!(dom.count_html_elements(&["i", "b"]), 2);
        dom.clone()
    };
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
    assert!(published.node(removed).is_some());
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
    collect_at_boundary(&mut vm);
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
    let baseline = live_nodes(&vm);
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
    // Variadic append also creates temporary fragments. They should die
    // even though none of them had a wrapper and the snapshot still exists.
    let before = snapshot.nodes().len();
    // Enter the next owner turn after exporting the snapshot. Do not
    // dereference any WeakRef before the collection. A synchronous GC
    // directly over the export frame may conservatively find a stale
    // pointer to the last unwrapped fragment.
    assert_eq!(vm.eval("refs.length").unwrap(), "200");
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline + 4);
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
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(w => !w.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), baseline);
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
    collect_at_boundary(&mut vm);
    vm.eval("two.appendChild(child); one = two = null;")
        .unwrap();
    collect_at_boundary(&mut vm);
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
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!refs[2].deref() && !refs[3].deref() && document.body.firstChild.tag === 12")
            .unwrap(),
        "true"
    );
}

#[test]
fn detached_subtree_spans_unwrapped_parser_elements() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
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
    // The static query may need a GC of its own before the owner can proceed.
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline + 5);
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
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline);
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
    collect_at_boundary(&mut vm);
    vm.eval(
        r#"globalThis.range = new Range();
        range.setStart(child, 0);
        child = null;"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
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
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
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
    // Physical cleanup remains deferred. The iterator already skips
    // cleared weak slots, so inspect the actual arena index here.
    assert_eq!(
        vm._context_host.borrow().oilpan_index_len_for_test(),
        before
    );
    vm.maintain_renderer_document_isolate_memory_pressure(now + std::time::Duration::from_secs(4));
    assert_eq!(vm.eval("dead.every(r => !r.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), before - 2);
    assert_eq!(
        vm._context_host.borrow().oilpan_index_len_for_test(),
        before - 2
    );
}

#[test]
fn detached_subtree_traces_past_the_old_size_cap_and_collects_listener_owners() {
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
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), before - 257 - 3 - 2);
    assert_eq!(
        vm.eval("refs.map(r => !!r.deref()).join()").unwrap(),
        "false,false,false"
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
    collect_at_boundary(&mut vm);
    vm.create_isolated_world("detached-tree", false).unwrap();
    vm.eval("document.body.appendChild(root); root = null")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("document.body.firstChild.firstChild === childRef.deref() && childRef.deref().mark === 68").unwrap(),"true");
}

#[test]
fn oilpan_end_of_turn_releases_construction_roots_before_owner_maintenance() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const owner = document.createElement('section');
            owner.innerHTML = '<output>ok</output><li>old</li>';
            globalThis.oldRef = new WeakRef(owner.children[1]);
            globalThis.kept = owner.firstChild;
            owner.lastChild.remove();
        })()"#,
    )
    .unwrap();
    // Deliberately bypass the host's explicit collection and pressure hooks.
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
    assert_eq!(
        vm.eval("!oldRef.deref() && kept.parentNode.textContent === 'ok'")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_isolated_world_keeps_its_own_nodes_without_pinning_unrelated_trees() {
    let mut vm = detached_vm();
    let initial = live_nodes(&vm);
    let world = vm.create_isolated_world("tree-owner", false).unwrap();
    vm.eval(
        r#"(() => {
            const owner = document.createElement('section');
            owner.innerHTML = '<li data-id="42"><b>ok</b></li>';
            owner.firstChild.mainExpando = 7;
            document.body.append(owner);
            globalThis.ownerRef = new WeakRef(owner);
            const spare = document.createElement('div');
            spare.innerHTML = '<li><i>a</i></li>';
            globalThis.spareRef = new WeakRef(spare.children[0]);
        })()"#,
    )
    .unwrap();
    vm.eval_in_isolated_context(
        world,
        r#"globalThis.kept = document.body.lastElementChild.firstChild;
           kept.worldExpando = 13;
           globalThis.list = kept.children;
           globalThis.data = kept.dataset;
           kept.parentElement.remove(); 'done'"#,
    )
    .unwrap();
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval("!spareRef.deref() && ownerRef.deref().firstChild.mainExpando === 7")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "kept.worldExpando === 13 && !kept.mainExpando && data.id === '42' && list[0] === kept.firstChild && kept.parentElement.textContent === 'ok'",
        )
        .unwrap(),
        "true"
    );
    vm.destroy_isolated_world_context(world);
    for _ in 0..3 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(vm.eval("!ownerRef.deref()").unwrap(), "true");
    assert_eq!(live_nodes(&vm), initial);
}

#[test]
fn oilpan_reclaims_unwrapped_parser_rows_and_fragments_without_losing_snapshot_data() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"document.body.innerHTML = '<section class="a"><span>one</span></section>'.repeat(64)"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline + 64 * 3);
    let snapshot = vm._context_host.borrow().dom_host().dom().clone();
    let leaf = snapshot
        .nodes()
        .find(|n| n.as_text().is_some())
        .unwrap()
        .id();
    vm.eval("document.body.replaceChildren()").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline);
    assert!(vm._context_host.borrow().dom_host().node(leaf).is_none());
    assert_eq!(
        snapshot.node(leaf).unwrap().as_text().unwrap().data(),
        "one"
    );
    vm.eval("document.body.innerHTML = '<span>two</span>'")
        .unwrap();
    assert!(vm._context_host.borrow().dom_host().node(leaf).is_none());
    assert_eq!(vm.eval("document.body.textContent").unwrap(), "two");
}

#[test]
fn oilpan_keeps_the_expando_of_an_unseen_sibling_through_reparenting() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const a = document.createElement('div');
        const b = document.createElement('div');
        a.innerHTML = '<span>moved</span><b>left</b>';
        b.innerHTML = '<i>other</i>';
        b.firstChild.tag = 99;
        globalThis.old = new WeakRef(a);
        globalThis.saved = a.firstChild;
        globalThis.destination = b;
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    vm.eval("destination.appendChild(saved); destination = null")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!old.deref() && saved.previousSibling.tag === 99 && saved.parentNode.textContent === 'othermoved'").unwrap(),"true");
    vm.eval("document.body.append(saved.parentNode); saved = null")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("document.body.firstChild.firstChild.tag").unwrap(),
        "99"
    );
}

#[test]
fn oilpan_listener_is_live_through_its_owner_and_dies_with_the_cycle() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
        globalThis.calls = 0;
        const root = document.createElement('section');
        const x = document.createElement('div');
        const f = () => { if (x.parentNode === root) ++calls };
        x.addEventListener('probe', f);
        root.append(x);
        globalThis.keep = root;
        globalThis.refs = [root, x, f].map(x => new WeakRef(x));
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("keep.firstChild.dispatchEvent(new Event('probe')); calls")
            .unwrap(),
        "1"
    );
    vm.eval("keep = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(r => !r.deref())").unwrap(), "true");
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn oilpan_listener_removal_unlinks_only_the_removed_callback() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.calls = 0;
        const x = document.createElement('div');
        globalThis.keep = x;
        const first = () => { calls += 1 };
        const second = () => { calls += 10 };
        const third = () => { calls += 100 };
        for (const f of [first, second, third]) x.addEventListener('probe', f);
        x.removeEventListener('probe', second);
        globalThis.ref = new WeakRef(second);
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("keep.dispatchEvent(new Event('probe')); !ref.deref() && calls === 101")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_views_and_ranges_follow_their_last_owner() {
    for (owner, access) in [
        (
            "x.dataset",
            "hold.key === 'abc' && hold === ref.deref().dataset",
        ),
        (
            "x.classList",
            "hold.contains('abc') && hold === ref.deref().classList",
        ),
        ("x.part", "hold === ref.deref().part"),
        ("x.style", "hold === ref.deref().style"),
        (
            "getComputedStyle(x)",
            "!!ref.deref() && hold !== getComputedStyle(ref.deref())",
        ),
        ("r", "hold.startContainer === ref.deref()"),
    ] {
        let mut vm = detached_vm();
        let baseline = live_nodes(&vm);
        vm.eval(&format!(
            r#"(() => {{
            const x = document.createElement('div');
            x.className = 'abc';
            x.setAttribute('data-key', 'abc');
            const r = document.createRange();
            if ('{owner}' === 'r') r.selectNodeContents(x);
            globalThis.hold = {owner};
            globalThis.ref = new WeakRef(x);
        }})()"#
        ))
        .unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(vm.eval(access).unwrap(), "true", "{owner}");
        vm.eval("hold = null").unwrap();
        for _ in 0..3 {
            collect_at_boundary(&mut vm);
        }
        assert_eq!(vm.eval("!ref.deref()").unwrap(), "true", "{owner}");
        assert_eq!(live_nodes(&vm), baseline, "{owner}");
    }
}

#[test]
fn oilpan_fresh_computed_style_is_not_retained_by_its_source() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const owner = document.body;
            globalThis.styleRef = new WeakRef(getComputedStyle(owner));
            globalThis.inlineStyleRef = new WeakRef(owner.style);
        })()"#,
    )
    .unwrap();
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval("!styleRef.deref() && document.body.style === inlineStyleRef.deref()")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_receiver_walk_stops_at_the_root_and_preserves_utf16_across_moves() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const box = document.createElement('section');
            box.innerHTML = '<li>head<!--skip--><b>a</b>tail<i>b</i></li>outside';
            globalThis.row = box.firstElementChild;
            row.firstElementChild.firstChild.data = '\ud800';
            row.lastElementChild.appendChild(document.createTextNode('\udc00'));
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const x = row.firstElementChild, y = row.lastElementChild;
                if (row.childElementCount !== 2 || x.nextElementSibling !== y ||
                    y.previousElementSibling !== x || x.previousElementSibling ||
                    row.nextSibling.data !== 'outside' || row.textContent !== 'head\ud800tailb\udc00')
                    return false;
                row.insertBefore(y, x);
                return row.textContent === 'headb\udc00\ud800tail' &&
                    y.nextSibling === x && y.parentElement === row &&
                    x.previousSibling === y && !x.nextElementSibling;
            })()"#,
        ).unwrap(),
        "true"
    );
}

#[test]
fn oilpan_snapshots_keep_value_links_across_moves_collection_and_owner_drop() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"document.body.innerHTML =
      '<div id="left"><span id="leaf">before</span></div><div id="right"></div>' +
      '<b>x</b>'.repeat(300)"#,
    )
    .unwrap();
    let (left, right, leaf, text, first) = {
        let owner = vm._context_host.borrow();
        let host = owner.dom_host();
        assert!(host.has_node_heap());
        let left = host.element_handle_by_id("left").unwrap();
        let right = host.element_handle_by_id("right").unwrap();
        let leaf = host.element_handle_by_id("leaf").unwrap();
        // Only carry scalar IDs into the collecting frame. A borrowed node
        // address on this stack is itself a conservative cppgc root.
        let text = host.dom().first_child(leaf).unwrap();
        (left, right, leaf, text, host.dom().clone())
    };
    vm.eval(
        r#"document.getElementById("right").appendChild(document.getElementById("leaf"));
      document.getElementById("leaf").firstChild.data = "after"; void 0"#,
    )
    .unwrap();
    let next = vm._context_host.borrow().dom_host().dom().clone();
    vm.eval("document.body.replaceChildren()").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(live_nodes(&vm), baseline);
    // Add exactly two nodes, avoiding the parser's temporary fragment.
    vm.eval(
        r#"document.body.appendChild(document.createElement("i"))
            .appendChild(document.createTextNode("new")); void 0"#,
    )
    .unwrap();
    let last = vm._context_host.borrow().dom_host().dom().clone();
    assert_eq!(last.nodes().count(), baseline + 2);
    assert_eq!(last.nodes().rev().count(), baseline + 2);
    assert!(last.node(leaf).is_none());
    drop(vm);
    std::thread::spawn(move || {
        for (snapshot, parent, value) in [(first, left, "before"), (next, right, "after")] {
            assert_eq!(snapshot.node(parent).unwrap().first_child(), Some(leaf));
            assert_eq!(snapshot.node(leaf).unwrap().parent_node(), Some(parent));
            assert_eq!(
                snapshot.node(text).unwrap().as_text().unwrap().data(),
                value
            );
        }
    })
    .join()
    .unwrap();
}

#[test]
fn native_node_refs_keep_splices_and_exported_chunks_consistent() {
    use moli_dom::native::NativeDom;

    fn check(dom: &NativeDom, parent: DomHandle, children: &[DomHandle]) {
        assert!(dom.child_ids(parent).eq(children.iter().copied()));
        assert!(
            dom.child_ids_reversed(parent)
                .eq(children.iter().rev().copied())
        );
        let expected = children
            .iter()
            .flat_map(|&row| [row, dom.first_child(row).unwrap()]);
        assert!(
            dom.light_subtree_handles(parent, false)
                .eq(expected.clone())
        );
        assert!(
            dom.light_subtree_handles(parent, true)
                .eq(std::iter::once(parent).chain(expected))
        );
        let root = dom.node_ref(parent).unwrap();
        let mut next = root.first_child();
        let mut prev = root.last_child();
        for (index, &child) in children.iter().enumerate() {
            let row = next.unwrap();
            assert_eq!(row.id(), child);
            assert_eq!(dom.child_index(parent, child), Some(index));
            let text = row.first_child().unwrap().id();
            // Climbing back out of a row must stop before its sibling.
            assert!(dom.light_subtree_handles(child, false).eq([text]));
            assert!(dom.light_subtree_handles(text, true).eq([text]));
            assert!(dom.light_subtree_handles(text, false).next().is_none());
            assert!(dom.is_ancestor(parent, text));
            assert!(dom.contains(parent, text));
            assert!(dom.is_host_including_inclusive_ancestor(child, text));
            assert!(!dom.contains(text, parent));
            assert_eq!(row.parent().unwrap().id(), parent);
            assert_eq!(row.value().parent_node(), Some(parent));
            assert_eq!(
                row.previous_sibling().map(|n| n.id()),
                index.checked_sub(1).map(|i| children[i])
            );
            assert_eq!(
                row.next_sibling().map(|n| n.id()),
                children.get(index + 1).copied()
            );
            assert_eq!(
                row.first_child().unwrap().value().as_text().unwrap().data(),
                "x"
            );
            next = row.next_sibling();
            let back = prev.unwrap();
            assert_eq!(back.id(), children[children.len() - 1 - index]);
            prev = back.previous_sibling();
        }
        assert!(next.is_none() && prev.is_none());
    }

    let mut vm = detached_vm();
    vm.eval(
        r#"
        document.body.innerHTML = '<div id="a">' + '<span>x</span>'.repeat(300) +
            '</div><div id="b"></div>';
        globalThis.kept = document.getElementById('a').children[128];
        kept.mark = 42;
    "#,
    )
    .unwrap();
    let (left, right, rows, before) = {
        let owner = vm._context_host.borrow();
        let host = owner.dom_host();
        assert!(host.has_node_heap());
        let left = host.element_handle_by_id("a").unwrap();
        let right = host.element_handle_by_id("b").unwrap();
        let rows = host.dom().child_ids(left).collect::<Vec<_>>();
        assert_eq!(rows.len(), 300);
        check(host.dom(), left, &rows);
        (left, right, rows, host.dom().clone())
    };
    // Move across snapshot pages, including source and anchor IDs whose
    // low bits collide. Exercise the first, middle, last and only cases.
    let after = {
        let mut owner = vm._context_host.borrow_mut();
        let host = owner.dom_host_mut();
        assert!(!host.insert_before(left, rows[1], Some(right)));
        assert!(!host.append_child(rows[0], left));
        for i in [128, 0, 256, 299] {
            assert!(host.append_child(right, rows[i]));
        }
        assert!(host.insert_before(right, rows[256], Some(rows[128])));
        assert!(host.insert_before(right, rows[0], Some(rows[0])));
        check(
            host.dom(),
            right,
            &[rows[256], rows[128], rows[0], rows[299]],
        );
        let copy = host.dom().clone();
        for i in [128, 256, 299, 0] {
            assert!(host.remove_child(right, rows[i]));
            assert!(host.dom().node_ref(rows[i]).unwrap().parent().is_none());
        }
        check(host.dom(), right, &[]);
        copy
    };
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("kept.parentNode === null && kept.mark === 42 && kept.firstChild.data === 'x'")
            .unwrap(),
        "true"
    );
    let retained = rows
        .iter()
        .copied()
        .filter(|id| ![rows[128], rows[0], rows[256], rows[299]].contains(id))
        .collect::<Vec<_>>();
    check(vm._context_host.borrow().dom_host().dom(), left, &retained);
    drop(vm);
    std::thread::spawn(move || {
        check(&before, left, &rows);
        check(&before, right, &[]);
        check(&after, left, &retained);
        check(&after, right, &[rows[256], rows[128], rows[0], rows[299]]);
    })
    .join()
    .unwrap();
}

#[test]
fn native_node_access_survives_reentrant_mutation_and_gc() {
    let mut vm = detached_vm();
    vm.eval(r#"
        const first = document.body.appendChild(document.createElement('div'));
        const second = document.body.appendChild(document.createElement('section'));
        const a = first.appendChild(document.createElement('i'));
        const b = first.appendChild(document.createElement('b'));
        const moves = [];
        const observer = new MutationObserver(records => {
            for (const record of records)
                moves.push([record.target.localName, record.addedNodes.length, record.removedNodes.length].join('/'));
            if (a.parentNode === second) first.insertBefore(a, b);
        });
        observer.observe(document.body, {childList: true, subtree: true});
        second.appendChild(a);
    "#).unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("moves.join(',')").unwrap(),
        "div/0/1,section/1/0,section/0/1,div/1/0"
    );
    assert_eq!(vm.eval("a.parentNode === first && a.nextSibling === b && b.previousSibling === a && second.firstChild === null").unwrap(), "true");
}

#[test]
fn oilpan_document_identity_follows_adoption_and_survives_page_switches() {
    let mut first = detached_vm();
    let mut second = detached_vm();
    let (doc, other, row, text, before, adopted) = {
        let mut owner = first._context_host.borrow_mut();
        let host = owner.dom_host_mut();
        assert!(host.has_node_heap());
        let body = host.document_body_handle().unwrap();
        let doc = host.document_handle();
        let other = host.create_detached_xml_document();
        let row = host.create_element("div");
        let text = host.create_text_node("first");
        assert!(host.append_child(row, text));
        assert!(host.append_child(body, row));
        let before = host.dom().clone();
        assert!(host.append_child(other, row));
        assert!(host.set_attribute(row, "DATA-X", "foreign"));
        assert_eq!(
            host.get_attribute(row, "DATA-X").as_deref(),
            Some("foreign")
        );
        assert_eq!(host.get_attribute(row, "data-x"), None);
        let adopted = host.dom().clone();
        for id in [row, text] {
            assert_eq!(host.node(id).unwrap().owner_document(), Some(other));
        }
        (doc, other, row, text, before, adopted)
    };
    second
        .eval("document.body.innerHTML = '<div>second</div>'; void 0")
        .unwrap();
    first.collect_renderer_document_isolate_garbage().unwrap();
    {
        let mut owner = first._context_host.borrow_mut();
        let host = owner.dom_host_mut();
        let body = host.document_body_handle().unwrap();
        assert!(host.append_child(body, row));
        assert!(host.set_attribute(row, "DATA-X", "home"));
        assert_eq!(host.get_attribute(row, "data-x").as_deref(), Some("home"));
        assert_eq!(host.node(text).unwrap().owner_document(), Some(doc));
        assert_eq!(
            host.dom().clone().node(text).unwrap().owner_document(),
            Some(doc)
        );
    }
    assert_eq!(second.eval("document.body.textContent").unwrap(), "second");
    drop(second);
    first.collect_renderer_document_isolate_garbage().unwrap();
    assert_eq!(first.eval("document.body.textContent").unwrap(), "first");
    drop(first);
    for id in [row, text] {
        assert_eq!(before.node(id).unwrap().owner_document(), Some(doc));
        assert_eq!(adopted.node(id).unwrap().owner_document(), Some(other));
    }
}

#[test]
fn cached_window_document_is_specific_to_its_receiver_and_realm() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
            const first = document;
            const frame = document.body.appendChild(document.createElement("iframe"));
            const child = frame.contentWindow;
            const second = child.document;
            const localGet = Object.getOwnPropertyDescriptor(window, "document").get;
            const childGet = Object.getOwnPropertyDescriptor(child, "document").get;
            for (let i = 0; i < 512; ++i) {
                if (first !== document || first !== window.document ||
                    second !== child.document || first === second) return false;
            }
            if (childGet.call(window) !== first || localGet.call(child) !== second)
                return false;
            second.open();
            second.write("<body>replacement</body>");
            second.close();
            return child.document === second && second.body.textContent === "replacement" &&
                first === window.document && localGet.call(child) === second;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn traversal_wrappers_own_detached_roots_and_the_current_node() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const tree = document.createElement("section");
        const node = tree.appendChild(document.createElement("i"));
        const current = document.createElement("span");
        node.tagValue = 41;
        current.tagValue = 47;
        const filter = {acceptNode() {return NodeFilter.FILTER_ACCEPT}};
        globalThis.it = document.createNodeIterator(tree, NodeFilter.SHOW_ELEMENT, filter);
        filter.iterator = it;
        globalThis.walk = document.createTreeWalker(tree);
        walk.currentNode = current;
        globalThis.probes = [tree,node,current,it,walk,filter].map(x=>new WeakRef(x));
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        it.root===walk.root, it.nextNode()===walk.root, it.nextNode().tagValue,
        walk.currentNode.tagValue, it.filter.iterator===it
    ].join()"#
        )
        .unwrap(),
        "true,true,41,47,true"
    );
    vm.eval("it=walk=null").unwrap();
    // The first collection clears wrapper weak handles. The next root
    // publication can then release both the traversal tree and current node.
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("probes.filter(r=>r.deref()!==undefined).length")
            .unwrap(),
        "0"
    );
}

#[test]
fn form_validity_keeps_the_control_and_its_inert_document_alive() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const d = document.implementation.createHTMLDocument("owner");
            const n = d.body.appendChild(d.createElement("input"));
            n.required = true;
            globalThis.validity = n.validity;
            globalThis.refs = [new WeakRef(n), new WeakRef(d)];
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const [control, d] = refs.map(r => r.deref());
                return validity.valueMissing && !!control && !!d &&
                    control.ownerDocument === d && d.body.firstChild === control;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    vm.eval("validity = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("refs.every(ref => !ref.deref())").unwrap(), "true");
}

#[test]
fn oilpan_range_and_traversal_back_references_do_not_root_a_detached_tree() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.refs = [];
        for (const kind of ["createRange", "createTreeWalker", "createNodeIterator"]) {
            const node = document.createElement("article");
            node.innerHTML = "<b></b>";
            const owner = kind === "createRange" ? document.createRange() : document[kind](node);
            if (kind === "createRange") owner.selectNodeContents(node);
            node.owner = owner;
            refs.push(new WeakRef(node), new WeakRef(owner));
        }
    })()"#,
    )
    .unwrap();
    for _ in 0..3 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval("refs.map(r => Number(!!r.deref())).join('')")
            .unwrap(),
        "000000"
    );
}

#[test]
fn oilpan_live_ranges_and_traversals_trace_their_updated_positions() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const box = document.createElement("div");
        const text = box.appendChild(document.createTextNode("abcd"));
        const range = globalThis.range = document.createRange();
        range.setStart(text, 2);
        range.setEnd(text, 4);
        const second = text.splitText(1);
        globalThis.old = new WeakRef(second);
        const root = document.createElement("article");
        root.innerHTML = "<i></i><b></b>";
        globalThis.walker = document.createTreeWalker(root);
        globalThis.it = document.createNodeIterator(root);
        it.nextNode();
        it.nextNode();
        walker.currentNode = root.firstChild;
        walker.currentNode.remove();
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (range.startContainer !== old.deref() || range.toString() !== "cd") return "split";
        old.deref().remove();
        if (walker.currentNode.localName !== "i" || walker.root !== it.root ||
            it.referenceNode !== it.root || it.nextNode().localName !== "b") return "iterator";
        globalThis.previous = new WeakRef(walker.currentNode);
        walker.currentNode = document.createElement("aside");
        return "ok";
    })()"#
        )
        .unwrap(),
        "ok"
    );
    for _ in 0..3 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval(
            r#"!old.deref() && !previous.deref() && range.collapsed &&
        range.startContainer.textContent === "a" && walker.currentNode.localName === "aside" &&
        it.referenceNode === walker.root.lastChild"#
        )
        .unwrap(),
        "true"
    );
}
