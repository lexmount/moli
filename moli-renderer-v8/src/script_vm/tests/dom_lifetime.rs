use super::*;
use crate::native_bridge::build_static_handle_node_list_wrapper;
use crate::native_bridge::identity::detached::{DetachedTree, Retention};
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
                    let list = build_static_handle_node_list_wrapper(scope, host, Some(&nodes));
                    drop(nodes);
                    let one: Arc<[DomHandle]> = Arc::from([body]);
                    let single = build_static_handle_node_list_wrapper(scope, host, Some(&one));
                    assert_eq!(Arc::strong_count(&one), 1);
                    let empty = build_static_handle_node_list_wrapper(scope, host, None);
                    assert_ne!(list, empty);
                    assert_ne!(single, empty);
                    assert_eq!(runtime.finalizer_count(), before);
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

fn audit_vm() -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm("https://detached.test/", "<!doctype html><body></body>");
    vm.with_default_context_scope_for_test(|_, host| {
        unsafe { &mut *host }.begin_snapshot_audit();
        Ok(())
    })
    .unwrap();
    vm
}

fn census(vm: &mut StandaloneScriptVmHarness) -> Vec<DetachedTree> {
    vm.with_default_context_scope_for_test(|_, host| Ok(unsafe { &mut *host }.detached_trees()))
        .unwrap()
}

fn trial(vm: &mut StandaloneScriptVmHarness, trees: &[DetachedTree], mode: Retention) -> usize {
    vm.with_default_context_scope_for_test(|scope, _| {
        let template = v8::ObjectTemplate::new(scope);
        assert!(template.set_internal_field_count(1));
        for tree in trees {
            tree.prepare(scope, mode, &template);
        }
        Ok(())
    })
    .unwrap();
    // No borrowed host, Local or pending script crosses this boundary.
    vm.renderer_document_isolate
        .clone()
        .with_renderer_document_isolate_mut(|isolate| {
            isolate.clear_kept_objects();
            isolate.low_memory_notification();
            isolate.low_memory_notification();
        });
    vm.with_default_context_scope_for_test(|scope, _| {
        Ok(trees
            .iter()
            .filter(|tree| tree.restore(scope, mode))
            .count())
    })
    .unwrap()
}

#[test]
fn detached_groups_keep_all_wrappers_from_any_member_and_dissolve_after_gc() {
    for mode in [Retention::Strong, Retention::PrivateArray, Retention::Cppgc] {
        let mut vm = audit_vm();
        vm.eval(
            r#"
            globalThis.saved = [];
            globalThis.refs = [];
            for (let i = 0; i < 4; i++) {
                const p = document.createElement('section');
                const c = document.createElement('span');
                const s = document.createElement('b');
                p.appendChild(c);
                p.appendChild(s);
                const nodes = [p,c,s];
                nodes.forEach((node, index) => {
                    node.mark = 10 * i + index;
                    const prototype = Object.create(Object.getPrototypeOf(node));
                    prototype.idBeforeGC = node.mark;
                    Object.setPrototypeOf(node, prototype);
                });
                if (i < 3) saved.push(nodes[i]);
                refs.push(nodes.map(node => new WeakRef(node)));
            }
            void 0;
        "#,
        )
        .unwrap();
        let trees = census(&mut vm);
        assert_eq!(trees.len(), 4, "{trees:?}");
        assert!(
            trees
                .iter()
                .all(|tree| tree.nodes == 3 && tree.wrappers() == 3)
        );
        let all = mode == Retention::Strong;
        assert_eq!(trial(&mut vm, &trees, mode), if all { 4 } else { 3 });
        assert_eq!(
            vm.eval(
                r#"saved.every((node, i) => {
            const p = i === 0 ? node : node.parentNode;
            return [p, p.firstChild, p.lastChild].every((n, j) =>
                n === refs[i][j].deref() && n.mark === 10 * i + j && n.idBeforeGC === n.mark);
        })"#
            )
            .unwrap(),
            "true"
        );
        assert_eq!(
            vm.eval("refs[3].every(w => w.deref() === undefined)")
                .unwrap(),
            (!all).to_string()
        );

        // The carrier must no longer tie a removed child to its surviving parent.
        vm.eval("saved[0].firstChild.remove(); document.body.appendChild(saved[0]); void 0")
            .unwrap();
        let child = census(&mut vm)
            .into_iter()
            .find(|tree| tree.nodes == 1)
            .unwrap();
        assert_ne!(child.root, trees[0].root);
        assert_eq!(trial(&mut vm, &[child], mode), usize::from(all));
        assert_eq!(
            vm.eval("refs[0][1].deref() === undefined").unwrap(),
            (!all).to_string()
        );
        assert_eq!(
            vm.eval("saved[0].mark + saved[0].firstChild.mark").unwrap(),
            "2"
        );
    }
}

#[test]
fn detached_census_counts_unwrapped_nodes_and_excludes_native_owners() {
    let mut vm = audit_vm();
    vm.eval(
        r#"(() => {
        document.body.innerHTML = '<span>abc</span>'.repeat(20);
        document.body.replaceChildren();
        for (let i = 0; i < 5; ++i) {
            const p = document.createElement('section');
            const child = document.createElement('b');
            p.appendChild(child);
            switch (i) {
                case 0:
                    globalThis.range = document.createRange();
                    range.setStart(child, 0);
                    break;
                case 1: child.addEventListener('test', () => p); break;
                case 2: globalThis.live = p.childNodes; break;
                case 3: globalThis.walker = document.createTreeWalker(child); break;
                case 4:
                    const observer = new MutationObserver(() => {});
                    observer.observe(document.body, {childList: true});
                    document.body.appendChild(p);
                    globalThis.snapshot = observer.takeRecords()[0].addedNodes;
                    observer.disconnect();
                    p.remove();
                    break;
            }
        }
    })()"#,
    )
    .unwrap();
    let trees = census(&mut vm);
    let bare: Vec<_> = trees
        .iter()
        .filter(|tree| tree.reasons.is_empty())
        .collect();
    assert_eq!(bare.len(), 20, "{trees:?}");
    assert!(bare.iter().all(|tree| tree.nodes == 2
        && tree.wrappers() == 0
        && tree.unregistered == 2
        && tree.string_bytes == 7));
    for reason in [
        "range",
        "event target",
        "query descriptor",
        "live query",
        "traversal",
        "snapshot",
    ] {
        assert!(
            trees.iter().any(|tree| tree.reasons.contains(reason)),
            "{reason}: {trees:?}"
        );
    }
    vm.eval("snapshot = null").unwrap();
    vm.collect_renderer_document_isolate_garbage().unwrap();
    assert!(
        census(&mut vm)
            .iter()
            .all(|tree| !tree.reasons.contains("snapshot"))
    );
}

#[test]
fn detached_census_keeps_adopted_nodes_and_tracks_live_owners() {
    let mut vm = audit_vm();
    vm.eval(
        r#"
        globalThis.moved = document.createElement('span');
        const other = document.implementation.createHTMLDocument('');
        other.adoptNode(moved);
        document.adoptNode(moved);
        globalThis.node = document.createElement('div');
        globalThis.observer = new MutationObserver(() => {});
        observer.observe(node, {attributes:true});
        globalThis.listener = () => node;
        node.addEventListener('test', listener);
        void 0
    "#,
    )
    .unwrap();
    let trees = census(&mut vm);
    assert!(
        trees.iter().any(|tree| tree.reasons.contains("adopted")),
        "{trees:?}"
    );
    let target = trees
        .iter()
        .find(|tree| tree.reasons.contains("observer"))
        .unwrap();
    assert!(target.reasons.contains("event target"));
    vm.eval("observer.disconnect(); node.removeEventListener('test', listener);")
        .unwrap();
    let trees = census(&mut vm);
    let released = trees.iter().find(|tree| tree.root == target.root).unwrap();
    assert!(released.reasons.is_empty(), "{released:?}");
    assert!(trees.iter().any(|tree| tree.reasons.contains("adopted")));
}

#[test]
fn removed_listener_only_keeps_target_when_the_callback_is_still_reachable() {
    let mut vm = audit_vm();
    vm.eval(
        r#"(() => {
            globalThis.refs = [];
            const inert = () => {};
            for (let i = 0; i < 5; ++i) {
                const target = document.createElement("div");
                target.number = i;
                const callback = i === 1 ? inert : () => target;
                if (i > 0) target.addEventListener("test", callback);
                if (i >= 3) target.removeEventListener("test", callback);
                if (i === 4) globalThis.savedCallback = callback;
                refs.push(new WeakRef(target));
            }
        })()"#,
    )
    .unwrap();
    let mut trees = census(&mut vm);
    assert_eq!(trees.len(), 5);
    // Keep both active registrations out of the trial, even when the
    // callback captures nothing. JS may independently hold a removed one.
    trees.retain(|tree| !tree.reasons.contains("event target"));
    assert_eq!(trees.len(), 3);
    assert_eq!(trial(&mut vm, &trees, Retention::Cppgc), 1);
    assert_eq!(
        vm.eval("refs.map(r => r.deref()?.number).join(',')")
            .unwrap(),
        ",1,2,,4"
    );
    vm.eval("savedCallback = null").unwrap();
    let remaining: Vec<_> = census(&mut vm)
        .into_iter()
        .filter(|tree| tree.reasons.is_empty())
        .collect();
    assert_eq!(remaining.len(), 1);
    assert_eq!(trial(&mut vm, &remaining, Retention::Cppgc), 0);
}

#[test]
fn detached_census_separates_zero_single_and_multiple_wrappers_across_chunks() {
    let mut vm = audit_vm();
    for batch in 1..=3 {
        vm.eval(
            r#"(() => {
            document.body.innerHTML = '<span>abc</span>'.repeat(100);
            document.body.replaceChildren();
            for (let i = 0; i < 100; ++i) {
                document.createElement('i');
                const parent = document.createElement('section');
                parent.appendChild(document.createElement('b'));
                document.body.appendChild(parent);
                parent.remove();
            }
        })()"#,
        )
        .unwrap();
        let trees = census(&mut vm);
        let mut counts = [(0, 0, 0); 3];
        let mut chunks = std::collections::BTreeSet::new();
        for tree in trees.iter().filter(|tree| tree.reasons.is_empty()) {
            let (groups, nodes, bytes) = &mut counts[tree.wrappers()];
            *groups += 1;
            *nodes += tree.nodes;
            *bytes += tree.string_bytes;
            chunks.extend(tree.chunks.iter().copied());
        }
        assert_eq!(
            counts,
            [
                (100 * batch, 200 * batch, 700 * batch),
                (100 * batch, 100 * batch, 100 * batch),
                (100 * batch, 200 * batch, 800 * batch)
            ]
        );
        assert!(chunks.len() >= 2 * batch);
    }
}
