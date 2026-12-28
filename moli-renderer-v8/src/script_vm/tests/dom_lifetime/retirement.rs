use super::*;
use crate::document_runtime::EventTargetHandle;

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
