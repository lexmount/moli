use super::*;
use crate::document_runtime::EventTargetHandle;

#[test]
fn oilpan_native_survivor_does_not_keep_a_retired_realm_alive() {
    let mut vm = detached_vm();
    vm.eval(
        r#"const body = document.body;
           body.innerHTML = '<span></span>';
           body.addEventListener('test', () => body);
           void body.children[0].classList"#,
    )
    .unwrap();
    let weak = vm.context_host_weak_for_test();
    let isolate = vm.renderer_document_isolate.clone();
    // Model a conservative stack root without depending on the compiler's
    // choice of stack slots. Only the native tree should survive teardown.
    let survivor = vm
        .with_default_context_scope_and_checkpoint_for_test(|_, host| {
            // SAFETY: The entered scope keeps the host alive for this read.
            let host = unsafe { &*host };
            Ok(host.pin_oilpan_node_for_test(host.dom_host().document_body_handle().unwrap()))
        })
        .unwrap();
    drop(vm);
    for _ in 0..2 {
        isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
    }
    assert!(weak.upgrade().is_none());
    drop(survivor);
}

#[test]
fn oilpan_discard_and_gc_reopen_a_partial_page_without_reusing_ids() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    let first = vm
        .with_default_context_scope_and_checkpoint_for_test(|_, host| {
            // SAFETY: This entered scope has exclusive host access. No
            // values or wrappers escape before the explicit discard.
            let host = unsafe { &mut *host }.dom_host_mut();
            assert!(host.has_node_heap());
            let start = host.dom().len();
            let end = start.div_ceil(256) * 256 + 32 * 256 + 11;
            let nodes: Vec<_> = (start..end).map(|_| host.create_element("div")).collect();
            host.retire_detached_element_leaves(&nodes);
            Ok(end)
        })
        .unwrap();
    collect_at_boundary(&mut vm);
    let last_page = first / 256;
    for offset in 0..3 {
        assert_eq!(
            vm._context_host.borrow().oilpan_active_pages_for_test(),
            [0]
        );
        vm.eval("globalThis.last = document.createElement('span'); void 0")
            .unwrap();
        collect_at_boundary(&mut vm);
        {
            let host = vm._context_host.borrow();
            assert_eq!(host.oilpan_active_pages_for_test(), [0, last_page]);
            assert_eq!(host.dom_host().dom().len(), first + offset + 1);
            assert!(
                host.dom_host()
                    .node(DomHandle::new(first + offset - 1))
                    .is_none()
            );
            assert!(
                host.dom_host()
                    .node(DomHandle::new(first + offset))
                    .is_some()
            );
        }
        vm.eval("last = null").unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(live_nodes(&vm), baseline);
    }
}

#[test]
fn oilpan_reaps_only_dead_listeners_and_cache_entries_across_batches() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.hits = 0;
        globalThis.kept = document.createElement('div');
        kept.addEventListener('pulse', () => ++hits);
        window.addEventListener('pulse', () => ++hits);
        "#,
    )
    .unwrap();
    let baseline = live_nodes(&vm);
    let kept = DomHandle::new(vm._context_host.borrow().dom_host().dom().len() - 1);
    // One death exercises direct removal. Larger batches exercise filtering
    // sparse tables and invalidating a run of partially occupied pages.
    for count in [1, 531, 1, 799] {
        let first = vm._context_host.borrow().dom_host().dom().len();
        vm.eval(&format!(
            r#"(() => {{
                const node = document.createElement('span');
                node.addEventListener('pulse', () => node.marker++);
                globalThis.gone = new WeakRef(node);
                for (let i = 1; i < {count}; ++i) document.createElement('span');
            }})()"#
        ))
        .unwrap();
        let victim = DomHandle::new(first);
        let target = EventTargetHandle::Node(victim);
        let (callback, before) = {
            let host = vm._context_host.borrow();
            let callback = host
                .events
                .listener_callback_ids(target, "pulse", false)
                .next()
                .unwrap();
            host.cache_preceding_mock_flow_counts([(kept, 17), (victim, 23)]);
            let before = host.dom_host().dom().clone();
            (callback, before)
        };
        assert_eq!(before.len(), first + count);
        collect_at_boundary(&mut vm);
        {
            let host = vm._context_host.borrow();
            assert!(!host.events.contains_target(target));
            assert!(host.event_callback_identities_for_test(callback).is_none());
            assert_eq!(host.cached_preceding_mock_flow_count(victim), None);
            assert_eq!(host.cached_preceding_mock_flow_count(kept), Some(17));
            let after = host.dom_host().dom().clone();
            assert_eq!(after.nodes().count(), baseline);
            assert_eq!(after.len(), first + count);
            assert!(before.node(victim).is_some());
            assert!(after.node(victim).is_none());
        }
        assert_eq!(
            vm.eval(
                "hits = 0; kept.dispatchEvent(new Event('pulse')); \
                 window.dispatchEvent(new Event('pulse')); hits === 2 && !gone.deref()",
            )
            .unwrap(),
            "true"
        );
    }
}

#[test]
fn oilpan_snapshot_and_iteration_agree_after_gc_before_reaping() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let start = vm._context_host.borrow().dom_host().dom().len();
    vm.eval(
        r#"
        globalThis.kept = Array.from({length: 300}, () => document.createElement("p"));
        globalThis.doomed = Array.from({length: 600}, () => document.createElement("i"));
        globalThis.tail = document.createElement("span");
        void 0;
        "#,
    )
    .unwrap();
    let (before, pages) = {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let nodes = dom.nodes();
        assert_eq!(nodes.size_hint().0, 0);
        assert!(nodes.size_hint().1.unwrap() >= nodes.len());
        assert!(!nodes.is_empty());
        (dom.clone(), host.oilpan_active_pages_for_test())
    };
    let kept = DomHandle::new(start);
    let tail = DomHandle::new(before.len() - 1);
    vm.eval("doomed = null").unwrap();

    // Exercise V8 alone, without the pressure controller or Graph::reap.
    // No live storage borrow or native handle crosses this collection.
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            if PRECISE_GC.get() == Some(&true) {
                // SAFETY: The previous turn published all roots. The snapshot
                // above contains only owned Rust values, never cppgc pointers.
                unsafe {
                    isolate
                        .get_cpp_heap()
                        .unwrap()
                        .collect_garbage_for_testing(v8::cppgc::EmbedderStackState::NoHeapPointers);
                }
            } else {
                isolate.low_memory_notification();
            }
        });

    let count = {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let after = dom.clone();
        let again = dom.clone();
        let ids = dom.nodes().map(|node| node.id()).collect::<Vec<_>>();
        assert!(
            ids.len() < before.nodes().len(),
            "V8 must clear some weak slots"
        );
        assert_eq!(dom.nodes().len(), ids.len());
        assert_eq!(after.nodes().len(), ids.len());
        assert_eq!(after.nodes().size_hint(), (ids.len(), Some(ids.len())));
        assert_eq!(after.len(), before.len());
        assert!(after.nodes().map(|node| node.id()).eq(ids.iter().copied()));
        assert!(
            again
                .nodes()
                .rev()
                .map(|node| node.id())
                .eq(ids.iter().copied().rev())
        );
        for node in before.nodes() {
            assert_eq!(
                after.node(node.id()).is_some(),
                dom.node(node.id()).is_some()
            );
        }
        // The unaffected page remains shared, as does the rebuilt tail page
        // on the second export. Reading the view must not reap arena pages.
        assert!(std::ptr::eq(
            before.node(kept).unwrap(),
            after.node(kept).unwrap()
        ));
        assert!(std::ptr::eq(
            after.node(tail).unwrap(),
            again.node(tail).unwrap()
        ));
        assert_eq!(host.oilpan_active_pages_for_test(), pages);
        ids.len()
    };
    collect_at_boundary(&mut vm);
    assert!(live_nodes(&vm) <= count);
    assert!(before.nodes().len() > count);
    assert_eq!(
        vm.eval("kept.length + ':' + tail.localName").unwrap(),
        "300:span"
    );
}

#[test]
fn oilpan_live_iterator_keeps_yielded_nodes_when_gc_clears_unread_slots() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.batch = Array.from({length: 512}, () => document.createElement("div"));
        void 0;
        "#,
    )
    .unwrap();
    vm.eval("batch = null").unwrap();

    let last = {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let mut nodes = dom.nodes();
        let first = nodes.next().unwrap();
        let last = nodes.next_back().unwrap();
        let before = nodes.len();
        let mut fork = nodes.iter();
        let bounds = nodes.size_hint();
        assert_eq!(bounds.0, 0);
        assert!(bounds.1.unwrap() >= before);
        assert_eq!(last.id().index() + 1, dom.len());
        // Keep only the normal iterator borrow. A conservative V8 collection
        // may run before the iterator advances again. Do not publish or reap.
        vm.renderer_document_isolate
            .with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
        let remaining = nodes.len();
        assert!(remaining < before);
        assert_eq!(fork.len(), remaining);
        assert_eq!(nodes.size_hint(), bounds);
        assert_eq!(fork.by_ref().count(), remaining);
        assert_eq!(nodes.by_ref().rev().count(), remaining);
        for cursor in [&mut nodes, &mut fork] {
            assert!(cursor.is_empty());
            assert_eq!(cursor.len(), 0);
            assert_eq!(cursor.size_hint(), (0, Some(0)));
            assert!(cursor.next().is_none());
            assert!(cursor.next_back().is_none());
        }
        assert!(std::ptr::eq(first, dom.node(first.id()).unwrap()));
        assert!(std::ptr::eq(last, dom.node(last.id()).unwrap()));
        last.id()
    };
    collect_at_boundary(&mut vm);
    assert!(vm._context_host.borrow().dom_host().node(last).is_none());
}
