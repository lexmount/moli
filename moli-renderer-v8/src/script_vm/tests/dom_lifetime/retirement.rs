use super::*;
use crate::document_runtime::EventTargetHandle;

#[test]
fn oilpan_reaping_unrelated_nodes_preserves_svg_use_updates() {
    let mut vm = detached_vm();
    vm.eval(
        r##"
        document.body.innerHTML = `<svg><defs>
            <rect id="a" fill="red"/><rect id="b" fill="blue"/>
        </defs><use id="icon" href="#a"/></svg>`;
        const icon = document.getElementById('icon');
        const discarded = new WeakRef(document.createElement('div'));
        "##,
    )
    .unwrap();
    let check_instance = |vm: &ScriptVm, target: &str, color: &str| {
        let dom = vm.document_runtime.dom_host();
        let icon = dom.element_handle_by_id("icon").unwrap();
        let (root, binding) = dom.svg_use_instance(icon).unwrap();
        assert_eq!(
            binding.source_root(),
            dom.element_handle_by_id(target).unwrap()
        );
        let rect = dom.child_handles(root).next().unwrap();
        assert_eq!(dom.get_attribute(rect, "fill").as_deref(), Some(color));
    };
    check_instance(&vm, "a", "red");
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!discarded.deref()").unwrap(), "true");
    vm.eval("icon.setAttribute('href', '#b')").unwrap();
    check_instance(&vm, "b", "blue");
    vm.eval("document.getElementById('b').setAttribute('fill', 'green')")
        .unwrap();
    check_instance(&vm, "b", "green");
}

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

#[test]
fn oilpan_first_text_receives_no_id_until_observed_and_keeps_real_tree_order() {
    use moli_dom::native::{Node, ParserFragment};
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: Exclusive synchronous test scope. No DOM borrow crosses JS.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let parse = host.fragment_nodes(document);
        let root = host.dom_host_mut().create_document_fragment();
        while host.dom_host().dom().len() % 256 != 252 {
            host.dom_host_mut().create_text_node("pad");
        }
        // Keep the indexed sibling on the original page. The first
        // text must still precede it in tree order after late export.
        assert!(!host.dom_host().has_html_element_candidates("b"));
        let old = host.dom_host().dom().clone();
        let (start, pending, late) = host.oilpan_number_counts_for_test();
        assert_eq!(pending, 0);
        let pages = host.oilpan_active_pages_for_test();
        let count = old.nodes().len();
        let before = crate::script_vm::moli_dom_memory_counters(host);
        parse.parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    parser.start("span", &[]);
                    parser.text("first");
                    parser.start("b", &[]);
                    parser.end();
                    parser.end();
                    parser.start("span", &[]);
                    parser.text("second");
                    parser.end();
                    parser.start("span", &[]);
                    parser.text("third");
                    parser.end();
                }
            ));
        });
        let dom = host.dom_host().dom();
        let high = start + 4;
        let expected = (high, 3, late);
        assert_eq!(host.oilpan_number_counts_for_test(), expected);
        assert_eq!(dom.len(), high);
        assert_eq!(dom.nodes().len(), count + 7);
        assert_eq!(dom.indexed_nodes().count(), count + 4);
        assert_eq!(dom.nodes().next().unwrap().id(), dom.document_node_id());
        let after = crate::script_vm::moli_dom_memory_counters(host);
        assert_eq!(after.text_node_count, before.text_node_count + 3);
        assert_eq!(after.text_bytes, before.text_bytes + 16);
        assert_eq!(host.oilpan_number_counts_for_test(), expected);
        assert_eq!(host.oilpan_active_pages_for_test(), pages);
        assert!(dom.node(DomHandle::new(high)).is_none());
        let mut forward = dom.nodes();
        assert_eq!(forward.by_ref().take(count + 4).count(), count + 4);
        let mut reverse = forward.iter();
        assert_eq!(forward.len(), 3);
        let top = dom.node_ref(root).unwrap();
        let first = top.first_child().unwrap();
        let second = first.next_sibling().unwrap();
        let third = second.next_sibling().unwrap();
        let a = first.first_child().unwrap();
        let b = first.first_element_child().unwrap();
        assert!(a.existing_id().is_none());
        let text = a.data().as_text().unwrap().data();
        assert_eq!(text, "first");
        assert!(a.next_sibling().unwrap().same_node(b));
        assert!(a.is_text() && !a.is_element());
        assert_eq!(host.oilpan_number_counts_for_test(), expected);

        // Read the second text first, crossing into a new physical page.
        // The first borrowed bytes remain valid when its own ID is issued.
        let second_text = second.first_child().unwrap();
        let second_id = second_text.id();
        assert_eq!(second_id.index(), high);
        assert_eq!(dom.first_child(second.id()), Some(second_id));
        assert_eq!(host.oilpan_active_pages_for_test().len(), pages.len() + 1);
        assert_eq!(forward.len(), 3);
        assert_eq!(forward.next().unwrap().id(), second_id);
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 1, 2, late + 1)
        );
        let first_id = forward.next().unwrap().id();
        assert_eq!(first_id, a.id());
        assert_eq!(text, "first");
        assert_eq!(first_id.index(), high + 1);
        assert!(first_id.index() > b.id().index());
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 2, 1, late + 2)
        );
        assert_eq!(dom.previous_sibling(b.id()), Some(first_id));
        assert_eq!(
            dom.node(first_id)
                .unwrap()
                .compare_document_position(dom, b.id()),
            Node::DOCUMENT_POSITION_FOLLOWING
        );
        let final_id = reverse.next_back().unwrap().id();
        assert_eq!(final_id.index(), high + 2);
        assert_eq!(third.first_child().unwrap().id(), final_id);
        assert_eq!(reverse.len(), 2);
        assert_eq!(forward.next_back().unwrap().id(), final_id);
        assert!(forward.is_empty());
        assert!(forward.next().is_none());
        assert_eq!(
            reverse.map(Node::id).collect::<Vec<_>>(),
            vec![second_id, first_id]
        );
        let snapshot = dom.clone();
        assert_eq!(snapshot.len(), high + 3);
        assert_eq!(snapshot.nodes().len(), count + 7);
        assert_eq!(snapshot.first_child(first.id()), Some(first_id));
        assert_eq!(
            snapshot.text_content(root).as_deref(),
            Some("firstsecondthird")
        );
        assert!(old.first_child(root).is_none());
        assert!(old.node(first_id).is_none());
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 3, 0, late + 3)
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_snapshot_never_reanimates_unissued_text_after_gc_before_reap() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let before = vm.moli_memory_counters().dom;
    vm.eval(
        r#"globalThis.batch = Array.from({length: 128}, () => {
        const box = document.createElement("div");
        box.innerHTML = "<span>payload</span>".repeat(6);
        return box;
    }); void 0"#,
    )
    .unwrap();
    let (high, pending, late) = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!(pending, 128 * 6 * 2);
    vm.eval("batch = null").unwrap();
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            if PRECISE_GC.get() == Some(&true) {
                // SAFETY: No managed pointer or DOM borrow crosses this call.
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
    let after = {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let live = dom.nodes().len();
        let visible = crate::script_vm::moli_dom_memory_counters(&host);
        let text = visible.text_node_count - before.text_node_count;
        // A span and its text now share one unnumbered branch.
        let survivors = text * 2;
        let bytes = visible.text_bytes - before.text_bytes;
        assert_eq!(visible.node_count, live);
        assert!(survivors < pending);
        assert_eq!(bytes, text * 7);
        assert_eq!(dom.len(), high);
        assert_eq!(dom.indexed_nodes().count() + survivors, live);
        assert_eq!(dom.len(), high);
        let after = dom.clone();
        assert_eq!(after.len(), high + survivors);
        assert_eq!(after.nodes().len(), live);
        assert_eq!(dom.nodes().len(), live);
        assert_eq!(dom.nodes().count(), live);
        assert_eq!(dom.nodes().rev().count(), live);
        assert_eq!(host.oilpan_number_counts_for_test().2, late + survivors);
        after
    };
    collect_at_boundary(&mut vm);
    let host = vm._context_host.borrow();
    let dom = host.dom_host().dom();
    assert_eq!(dom.len(), after.len());
    assert_eq!(host.oilpan_number_counts_for_test().1, 0);
    assert_eq!(dom.clone().nodes().len(), dom.nodes().len());
}
#[test]
fn oilpan_late_ids_survive_js_reordering_observers_and_teardown() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.box = document.createElement("div");
        box.innerHTML = "<span>one</span><span>two</span><span>three</span>";
        void 0"#,
    )
    .unwrap();
    let old = vm._context_host.borrow().dom_host().dom().clone();
    let ids = old
        .nodes()
        .filter(|node| node.is_html_element_named("span"))
        .map(|node| node.first_child().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 3);
    vm.eval(
        r#"(() => {
        const first = box.firstElementChild;
        const second = first.nextElementSibling;
        const third = second.nextElementSibling;
        globalThis.held = first.firstChild;
        held.tag = 41;
        second.prepend(document.createElement("i"));
        const observer = new MutationObserver(() => {});
        observer.observe(third, {childList: true});
        third.replaceChildren();
        globalThis.removed = observer.takeRecords()[0].removedNodes;
        observer.disconnect();
        first.replaceChildren();
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (held.data !== "one" || held.tag !== 41 || held.parentNode !== null ||
            box.children[1].childNodes[1].data !== "two" ||
            removed[0].data !== "three" || removed[0].parentNode !== null) return false;
        document.body.appendChild(removed[0]);
        document.body.appendChild(held);
        return document.body.lastChild === held;
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    {
        let host = vm._context_host.borrow();
        let after = host.dom_host().dom().clone();
        for id in &ids {
            assert!(old.parent_node(*id).is_some());
            assert!(after.node(*id).is_some());
            assert!(host.node_reflector_status_for_test(*id).1);
        }
        assert_ne!(old.parent_node(ids[0]), after.parent_node(ids[0]));
        assert_eq!(after.previous_sibling(ids[0]), Some(ids[2]));
    }
    vm.close_page_context_resources_for_context_teardown();
    let host = vm._context_host.borrow();
    for id in ids {
        assert_eq!(host.node_reflector_status_for_test(id), (true, true));
    }
}

#[test]
fn oilpan_late_id_during_failed_xml_parse_does_not_belong_to_resource() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: The parser and the resource callback are synchronous.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let parse = host.fragment_nodes(document);
        let root = host.dom_host_mut().create_document_fragment();
        parse.parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    parser.start("span", &[]);
                    parser.text("survives");
                    parser.end();
                }
            ));
        });
        let parent = host.dom_host().dom().first_child(root).unwrap();
        let before = host.dom_host().dom().len();
        let mut retained = None;
        let mut copied = None;
        let resource = host.dom_host_mut().install_svg_use_resource_document(
            url::Url::parse("https://example.test/invalid.svg").unwrap(),
            |tree, resource| {
                assert_eq!(resource.index(), before);
                // This first observation occurs *inside* the private XML
                // allocation range. The previous tree still owns its Text.
                retained = tree.dom().first_child(parent);
                assert_eq!(retained.unwrap().index(), before + 1);
                let copied_dom = tree.dom().clone();
                assert_eq!(
                    copied_dom
                        .created_in(before..copied_dom.len())
                        .collect::<Vec<_>>(),
                    vec![resource]
                );
                copied = Some(copied_dom);
                None
            },
        );
        assert!(resource.is_none());
        let dom = host.dom_host().dom();
        let text = retained.unwrap();
        assert!(dom.node(DomHandle::new(before)).is_none());
        assert!(copied.unwrap().node(DomHandle::new(before)).is_some());
        assert_eq!(dom.first_child(parent), Some(text));
        assert_eq!(dom.node(text).unwrap().data_value(), Some("survives"));
        assert_eq!(dom.text_content(root).as_deref(), Some("survives"));
        let following = host.dom_host_mut().create_text_node("next");
        assert!(following.index() > text.index());
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_snapshot_with_open_parser_and_unwind_preserves_each_publication() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: Catch the unwind entirely inside this synchronous Rust
        // callback, before unwinding through any V8 frame.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let parse = host.fragment_nodes(document);
        let root = host.dom_host_mut().create_document_fragment();
        let before = crate::script_vm::moli_dom_memory_counters(host);
        let mut first = None;
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            parse.parse(|| {
                ParserFragment::build(host.dom_host_mut(), root, document, |parser| {
                    parser.start("span", &[]);
                    parser.text("a");
                    first = Some(parser.snapshot_for_test());
                    parser.end();
                    parser.start("b", &[]);
                    parser.text("b");
                    panic!("stop on an open element");
                });
            });
        }));
        assert!(failure.is_err());
        let first = first.unwrap();
        let old = first.first_child(root).unwrap();
        let first_id = first.first_child(old).unwrap();
        let dom = host.dom_host().dom();
        let mixed = crate::script_vm::moli_dom_memory_counters(host);
        assert_eq!(mixed.text_node_count, before.text_node_count + 2);
        assert_eq!(mixed.text_bytes, before.text_bytes + 2);
        assert_eq!(host.oilpan_number_counts_for_test().1, 1);
        let second = dom.clone();
        assert_eq!(second.text_content(root).as_deref(), Some("ab"));
        assert_eq!(first.text_content(root).as_deref(), Some("a"));
        assert_eq!(second.first_child(old), Some(first_id));
        let new_text = second
            .first_child(second.next_sibling(old).unwrap())
            .unwrap();
        assert!(first.node(new_text).is_none());
        assert_eq!(second.len(), first.len() + 2);
        assert_eq!(dom.nodes().len(), second.nodes().len());
        let published = crate::script_vm::moli_dom_memory_counters(host);
        assert_eq!(published.text_node_count, mixed.text_node_count);
        assert_eq!(published.text_bytes, mixed.text_bytes);
        assert_eq!(host.oilpan_number_counts_for_test().1, 0);
        let fresh = host.dom_host_mut().create_text_node("outside");
        assert_eq!(fresh.index(), second.len());
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_unobserved_text_materializes_at_splice_and_callback_boundaries() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.box = document.createElement("div");
        box.innerHTML = "<span>a</span><span>b</span><span>c</span>";
        void 0"#,
    )
    .unwrap();
    let counts = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!(counts.1, 6);
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (box.textContent !== "abc" || box.querySelectorAll("span").length !== 3)
            return false;
        const [a,b,c] = [box.children[0], box.children[1], box.children[2]];
        const observer = new MutationObserver(() => {});
        observer.observe(c, {childList:true});
        a.prepend(document.createElement("b"));
        const range = document.createRange();
        range.selectNodeContents(b);
        globalThis.moved = b.firstChild;
        moved.expando = 99;
        range.deleteContents();
        c.replaceChildren();
        globalThis.held = observer.takeRecords()[0].removedNodes;
        observer.disconnect();
        return a.lastChild.data === "a" && !b.hasChildNodes() && held[0].data === "c";
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (held[0].parentNode !== null || moved.parentNode !== null || moved.expando !== 99)
            return false;
        box.appendChild(moved);
        box.appendChild(held[0]);
        return box.lastChild === held[0] && box.lastChild.previousSibling === moved;
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test().2,
        counts.2 + 6
    );
}

#[test]
fn oilpan_memory_inspection_counts_each_unissued_leaf_without_publishing_or_pinning() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let initial = vm.moli_memory_counters().dom;
    vm.eval(
        r#"
        globalThis.probe = document.createElement("div");
        probe.innerHTML = "<span>alpha</span>".repeat(257);
        void 0
    "#,
    )
    .unwrap();
    let counters = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!(counters.1, 257 * 2);
    for _ in 0..2 {
        let reading = vm.moli_memory_counters().dom;
        let host = vm._context_host.borrow();
        assert_eq!(reading.node_count, host.dom_host().dom().nodes().len());
        assert_eq!(reading.text_node_count, initial.text_node_count + 257);
        assert_eq!(reading.text_bytes, initial.text_bytes + 257 * 5);
        assert_eq!(
            reading.inline_script_text_bytes,
            initial.inline_script_text_bytes
        );
        assert_eq!(host.oilpan_number_counts_for_test(), counters);
    }
    vm.eval("probe = null").unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    let after = vm.moli_memory_counters().dom;
    assert_eq!(after.text_node_count, initial.text_node_count);
    assert_eq!(after.node_count, initial.node_count);
    let final_counts = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!(final_counts, (counters.0, 0, counters.2));
}

#[test]
fn adoption_reactions_keep_previous_documents_alive_until_delivery() {
    use crate::custom_elements;
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.seen = [];
        customElements.define('x-reaction-owner',class extends HTMLElement {
            static get observedAttributes() {return ['flag']}
            adoptedCallback(oldDoc, newDoc) {
                seen.push(oldDoc.title, newDoc===document);
                this.setAttribute('flag','yes');
            }
            attributeChangedCallback() {
                if (typeof gc === 'function') gc();
                seen.push('nested');
            }
        });
        const old = [];
        for (const id of ['alpha','beta']) {
            document.body.appendChild(document.createElement('x-reaction-owner')).id=id;
            old.push(document.implementation.createHTMLDocument(id));
        }
        globalThis.beforeAdoption = old;
        globalThis.references = old.map(doc=>new WeakRef(doc));
    })()"#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
        // SAFETY: The entered context owns this host. Resolve every ID
        // before handing control to the reaction coordinator.
        let targets = {
            let dom = unsafe { &*host }.dom_host();
            let main = dom.document_handle();
            let documents = dom
                .dom()
                .nodes()
                .filter(|n| n.is_document() && n.id() != main)
                .map(|n| n.id())
                .collect::<Vec<_>>();
            assert_eq!(documents.len(), 2);
            ["alpha", "beta"]
                .into_iter()
                .zip(documents)
                .map(
                    |(id, old_document)| custom_elements::AdoptionCallbackTarget {
                        handle: dom.element_handle_by_id(id).unwrap(),
                        old_document,
                        new_document: main,
                    },
                )
                .collect::<Vec<_>>()
        };
        custom_elements::push_parser_custom_element_reaction_queue(host);
        assert!(custom_elements::enqueue_adopted_callbacks(
            scope, host, &targets
        ));
        Ok(())
    })
    .unwrap();
    vm.eval("beforeAdoption = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("references.every(r=>!!r.deref())").unwrap(), "true");
    collect_at_boundary(&mut vm);
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
        custom_elements::flush_parser_custom_element_reaction_queue(scope, host);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval("seen.join()").unwrap(),
        "alpha,true,nested,beta,true,nested"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("references.some(r=>!!r.deref())").unwrap(), "false");
}

#[test]
fn oilpan_nested_first_children_publish_only_referenced_prefixes() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: The test owns the host synchronously. No script runs
        // during construction, index inspection or publication.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let root = host.dom_host_mut().create_document_fragment();
        while host.dom_host().dom().len() % 256 != 253 {
            host.dom_host_mut().create_text_node("pad");
        }
        // Two explicitly indexed sibling roots each own a pending Text.
        // Only the previously unqueried span/b path should be exported.
        assert!(!host.dom_host().has_html_element_candidates("i"));
        assert!(!host.dom_host().has_html_element_candidates("q"));
        let old = host.dom_host().dom().clone();
        let (start, pending, late) = host.oilpan_number_counts_for_test();
        assert_eq!(pending, 0);
        let pages = host.oilpan_active_pages_for_test();
        host.fragment_nodes(document).parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    parser.start("article", &[]);
                    parser.start("span", &[]);
                    parser.start("b", &[]);
                    parser.text("first");
                    parser.end();
                    parser.start("i", &[]);
                    parser.text("tail");
                    parser.end();
                    parser.end();
                    parser.start("q", &[]);
                    parser.text("later");
                    parser.end();
                    parser.end();
                }
            ));
        });
        let dom = host.dom_host().dom();
        let high = start + 3;
        let expected = (high, 5, late);
        assert_eq!(host.oilpan_number_counts_for_test(), expected);
        assert_eq!(dom.nodes().len(), old.nodes().len() + 8);
        assert_eq!(dom.count_html_elements(&["span", "b", "i", "q"]), 4);
        let reading = crate::script_vm::moli_dom_memory_counters(host);
        assert_eq!(reading.node_count, dom.nodes().len());
        assert!(!host.dom_host().has_html_element_candidates("button"));
        assert!(host.dom_host().has_html_element_candidates("i"));
        assert_eq!(host.oilpan_number_counts_for_test(), expected);

        let article = dom.node_ref(root).unwrap().first_child().unwrap();
        let span = article.first_child().unwrap();
        let bold = span.first_child().unwrap();
        let first = bold.first_child().unwrap();
        assert!(span.existing_id().is_none());
        assert!(bold.existing_id().is_none());
        assert!(first.existing_id().is_none());
        let bytes = first.data().as_text().unwrap().data();
        assert_eq!(bytes, "first");
        assert!(host.dom_host().has_html_element_candidates("b"));
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 2, 3, late + 2)
        );
        assert_eq!(host.oilpan_active_pages_for_test().len(), pages.len() + 1);
        assert_eq!(span.id().index(), high);
        assert_eq!(bold.id().index(), high + 1);
        assert!(first.existing_id().is_none());
        assert_eq!(
            bold.next_sibling()
                .unwrap()
                .previous_sibling()
                .unwrap()
                .id(),
            bold.id()
        );
        assert_eq!(dom.first_child(span.id()), Some(bold.id()));
        let snapshot = dom.clone();
        assert_eq!(bytes, "first");
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 5, 0, late + 5)
        );
        assert_eq!(snapshot.first_child(bold.id()), Some(first.id()));
        assert_eq!(
            snapshot.text_content(root).as_deref(),
            Some("firsttaillater")
        );
        assert_eq!(old.first_child(root), None);
        assert_eq!(dom.nodes().len(), snapshot.nodes().count());
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_first_chain_moves_preserve_observer_records_and_adoption() {
    let mut vm = detached_vm();
    assert_eq!(vm.eval(r#"(() => {
        const make = () => {
            const root = document.createElement("div");
            root.innerHTML = "<article><span><b>nested</b></span></article>";
            return root.firstElementChild;
        };
        const before = make();
        const observer = new MutationObserver(() => {});
        observer.observe(before, {childList: true});
        before.prepend(document.createElement("q"));
        const saved = observer.takeRecords()[0].nextSibling;
        if (!saved || saved !== before.lastChild) return false;
        saved.token = 49;
        before.replaceChildren();
        globalThis.removed = observer.takeRecords()[0].removedNodes;
        if (removed[1] !== saved || saved.parentNode) return false;
        observer.disconnect();

        const after = make();
        after.append(document.createElement("i"));
        if (after.childNodes.length !== 2 || after.firstChild.nextSibling !== after.lastChild) return false;
        const list = after.querySelectorAll("b");
        globalThis.target = document.implementation.createHTMLDocument("other");
        globalThis.moved = make();
        if (target.adoptNode(moved) !== moved) return false;
        target.body.appendChild(moved);
        globalThis.kept = list;
        after.firstChild.remove();
        return true;
    })()"#).unwrap(),"true");
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
        if (removed[1].token !== 49 || removed[1].firstChild.firstChild.data !== "nested") return false;
        if (kept[0].parentNode.parentNode !== null || kept[0].textContent !== "nested") return false;
        const text = moved.firstChild.firstChild.firstChild;
        if (!text.isConnected || text.ownerDocument !== target || text.data !== "nested") return false;
        document.body.appendChild(moved);
        return text === moved.firstChild.firstChild.firstChild &&
            text.ownerDocument === document && text.isConnected;
    })()"#).unwrap(),"true");
}

#[test]
fn oilpan_document_title_follows_light_tree_order_across_pages_and_documents() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            document.body.innerHTML = '<p><b>row</b></p>'.repeat(600);
            if (document.title !== '') throw new Error('unexpected initial title');
            globalThis.late = document.createElement('title');
            late.textContent = ' late   title ';
            const foreign = document.createElementNS('http://www.w3.org/2000/svg', 'title');
            foreign.textContent = 'svg';
            document.body.append(foreign, late);
        })()"#,
    )
    .unwrap();
    let check = |vm: &ScriptVm, expected: &str| {
        let host = vm._context_host.borrow();
        let before = host.oilpan_number_counts_for_test();
        assert_eq!(host.dom_host().dom().document_title(), expected);
        assert_eq!(host.oilpan_number_counts_for_test(), before);
    };
    check(&vm, "late title");
    vm.eval("globalThis.early = document.head.appendChild(document.createElement('title')); early.textContent = 'first'").unwrap();
    check(&vm, "first");
    vm.eval("early.remove()").unwrap();
    collect_at_boundary(&mut vm);
    check(&vm, "late title");
    vm.eval("document.implementation.createHTMLDocument('').adoptNode(late); void 0")
        .unwrap();
    check(&vm, "");
    vm.eval("document.title = 'restored'").unwrap();
    check(&vm, "restored");
}

#[test]
fn oilpan_registered_counts_match_each_page_after_allocation_and_gc() {
    let mut vm = detached_vm();
    let check = |vm: &ScriptVm, frames, custom| {
        let host = vm._context_host.borrow();
        let before = host.oilpan_number_counts_for_test();
        let dom = host.dom_host().dom();
        assert_eq!(dom.count_html_elements(&["iframe", "frame"]), frames);
        assert_eq!(dom.count_html_elements(&["very-long-element-name"]), custom);
        assert_eq!(
            dom.count_html_elements(&["iframe", "very-long-element-name", "frame"]),
            frames + custom
        );
        assert_eq!(host.oilpan_number_counts_for_test(), before);
    };
    vm.eval(
        r#"(() => {
        globalThis.items = Array.from({length: 800}, () => document.createElement('div'));
        items.push(document.createElementNS('http://www.w3.org/2000/svg', 'iframe'));
    })()"#,
    )
    .unwrap();
    check(&vm, 0, 0);
    vm.eval(
        r#"(() => {
        globalThis.heldFrames = [document.createElement('iframe'), document.createElement('frame')];
        globalThis.extra = document.createElement('very-long-element-name');
        const other = document.implementation.createHTMLDocument('');
        other.adoptNode(heldFrames[1]);
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    check(&vm, 2, 1);
    vm.eval("heldFrames = null; extra = null").unwrap();
    collect_at_boundary(&mut vm);
    check(&vm, 0, 0);
}

#[test]
fn oilpan_unpublished_chains_are_absent_after_weak_clearing_before_reap() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.held = [
            document.createElement("iframe"),
            document.createElementNS("http://www.w3.org/2000/svg", "frame")
        ]; void 0"#,
    )
    .unwrap();
    let check_counts = |vm: &ScriptVm, trees: usize| {
        let host = vm._context_host.borrow();
        let before = host.oilpan_number_counts_for_test();
        let dom = host.dom_host().dom();
        assert_eq!(dom.count_html_elements(&["iframe", "frame"]), 1);
        let ordinary = dom.count_html_elements(&["pre"]);
        // A mixed query also sees unnumbered spans, without issuing IDs.
        assert_eq!(
            dom.count_html_elements(&["iframe", "frame", "pre", "span"]),
            1 + ordinary + 12 * trees
        );
        assert_eq!(host.oilpan_number_counts_for_test(), before);
        ordinary
    };
    collect_at_boundary(&mut vm);
    let baseline = vm.moli_memory_counters().dom;
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: No script or overlapping host access.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        for _ in 0..48 {
            // Unlike frame owners, pre is both registered and eligible
            // for weak clearing when detached.
            host.dom_host_mut().create_element("pre");
            let root = host.dom_host_mut().create_document_fragment();
            host.fragment_nodes(document).parse(|| {
                assert!(ParserFragment::build(
                    host.dom_host_mut(),
                    root,
                    document,
                    |parser| {
                        for _ in 0..12 {
                            parser.start("span", &[]);
                        }
                        parser.text("payload");
                        for _ in 0..12 {
                            parser.end();
                        }
                    }
                ));
            });
        }
        assert_eq!(host.oilpan_number_counts_for_test().1, 48 * 12);
        Ok(())
    })
    .unwrap();
    // A native callback scope alone does not publish construction pins.
    assert_eq!(check_counts(&vm, 48), 48);
    vm.eval("void 0").unwrap();
    let (high, _, late) = vm._context_host.borrow().oilpan_number_counts_for_test();
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            if PRECISE_GC.get() == Some(&true) {
                // SAFETY: No managed pointers or DOM borrows remain on the stack.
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
    {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let live = dom.nodes().len();
        let current = crate::script_vm::moli_dom_memory_counters(&host);
        let surviving_trees = current.text_node_count - baseline.text_node_count;
        assert!(surviving_trees < 48);
        let surviving_pre = check_counts(&vm, surviving_trees);
        assert!(surviving_pre < 48);
        assert_eq!(current.node_count, live);
        assert_eq!(
            current.text_bytes,
            baseline.text_bytes + 7 * surviving_trees
        );
        assert_eq!(dom.indexed_nodes().count() + 12 * surviving_trees, live);
        assert_eq!(dom.len(), high);
        let snapshot = dom.clone();
        assert_eq!(snapshot.len(), high + 12 * surviving_trees);
        assert_eq!(snapshot.nodes().len(), live);
        assert_eq!(snapshot.count_html_elements(&["pre"]), surviving_pre);
        assert_eq!(
            host.oilpan_number_counts_for_test().2,
            late + 12 * surviving_trees
        );
    }
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test().1,
        0
    );
}

#[test]
fn oilpan_primary_wrappers_keep_unissued_relatives_alive_until_the_first_numeric_use() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const root = document.createElement("div");
            root.innerHTML = "<article><span><b>held</b></span></article>";
            const span = root.firstElementChild.firstElementChild;
            span.state = 41;
            const bold = span.firstElementChild;
            const text = bold.firstChild;
            text.state = 42;
            globalThis.kept = bold;
            globalThis.textProbe = new WeakRef(text);
            return bold.nodeType === Node.ELEMENT_NODE && bold.nodeValue === null &&
                bold.textContent === "held" && text.nodeType === Node.TEXT_NODE &&
                text.nodeValue === "held" && text.data === "held" && text.length === 4 &&
                span.firstElementChild === bold && text.parentNode === bold;
        })()"#
        )
        .unwrap(),
        "true"
    );
    let initial = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!((initial.1, initial.2), (4, 0));
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const text = textProbe.deref();
            return !!text && text === kept.firstChild && text.state === 42 &&
                kept.parentElement.state === 41 && kept.parentElement.firstChild === kept;
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        initial
    );

    // Publishing the b must register its complete path through the article.
    // Its text remains on its new owner's first-child edge.
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: The owner and the retained wrapper keep the chain alive.
        let host = unsafe { &*host };
        let dom = host.dom_host().dom();
        let root = dom
            .indexed_nodes()
            .find(|node| node.is_html_element_named("div"))
            .unwrap();
        let article = dom.node_ref(root.id()).unwrap().first_child().unwrap();
        assert!(article.existing_id().is_none());
        let span = article.first_child().unwrap();
        let bold = span.first_child().unwrap();
        let text = bold.first_child().unwrap();
        assert!(span.existing_id().is_none() && bold.existing_id().is_none());
        assert_eq!(bold.id().index(), initial.0 + 2);
        assert_eq!(
            host.node_reflector_status_for_test(article.id()),
            (false, true)
        );
        assert_eq!(
            host.node_reflector_status_for_test(span.id()),
            (false, true)
        );
        assert_eq!(
            host.node_reflector_status_for_test(bold.id()),
            (false, true)
        );
        assert!(text.existing_id().is_none());
        assert_eq!(host.oilpan_number_counts_for_test(), (initial.0 + 3, 1, 3));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const observed = new MutationObserver(() => {});
            observed.observe(kept, {childList:true});
            kept.setAttribute("data-registered", "yes");
            kept.replaceChildren();
            globalThis.removed = observed.takeRecords()[0].removedNodes;
            observed.disconnect();
            return removed[0] === textProbe.deref() && kept.parentElement.firstChild === kept;
        })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test().1,
        0
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
            if (removed[0].parentNode || removed[0].state !== 42 ||
                    kept.getAttribute("data-registered") !== "yes") return false;
            kept.appendChild(removed[0]);
            const foreign = document.implementation.createHTMLDocument("other");
            return foreign.adoptNode(kept) === kept &&
                kept.firstChild.ownerDocument === foreign && kept.firstChild === removed[0];
        })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_retirement_publishes_wrapped_prefixes_before_the_complete_snapshot() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.root = document.createElement("div");
        root.innerHTML = "<article><b>one</b></article><article><b>two</b></article>";
        globalThis.last = root.lastElementChild.firstElementChild;
        last.state = 28;
        void 0"#,
    )
    .unwrap();
    let initial = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!((initial.1, initial.2), (6, 0));
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("root.lastChild.firstChild === last && last.state === 28")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        initial
    );
    vm.close_page_context_resources_for_context_teardown();
    let host = vm._context_host.borrow();
    let dom = host.dom_host().dom();
    let registered = DomHandle::new(initial.0 + 1);
    assert_eq!(
        host.node_reflector_status_for_test(DomHandle::new(initial.0)),
        (true, true)
    );
    assert_eq!(
        host.node_reflector_status_for_test(registered),
        (true, true)
    );
    assert_eq!(dom.text_content(registered).as_deref(), Some("two"));
    let root = dom
        .nodes()
        .find(|node| node.is_html_element_named("div"))
        .unwrap();
    let first = dom.node(root.first_child().unwrap()).unwrap();
    let unwrapped = first.first_child().unwrap();
    assert!(unwrapped.index() > registered.index());
    assert_eq!(
        host.node_reflector_status_for_test(unwrapped),
        (false, false)
    );
    assert_eq!(dom.text_content(unwrapped).as_deref(), Some("one"));
}

#[test]
fn oilpan_unissued_wrapper_cycles_do_not_root_detached_owners() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"globalThis.probes=Array.from({length:16}, () => {
        const root = document.createElement("div");
        root.innerHTML = "<article><b>gone</b></article>";
        const bold = root.firstElementChild.firstElementChild;
        bold.firstChild.again = bold;
        return new WeakRef(bold);
    }); void 0"#,
    )
    .unwrap();
    let initial = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!((initial.1, initial.2), (48, 0));
    collect_at_boundary(&mut vm);
    vm.eval("void 0").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("probes.every(ref => ref.deref() === undefined)")
            .unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), baseline);
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        (initial.0, 0, 0)
    );
}

#[test]
fn oilpan_pending_siblings_iterate_once_even_with_owner_pages_registered_out_of_order() {
    use moli_dom::native::{Node, ParserFragment};
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: Synchronous construction and inspection on the host thread.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let root = host.dom_host_mut().create_document_fragment();
        while host.dom_host().dom().len() % 256 != 255 {
            host.dom_host_mut().create_text_node("pad");
        }
        let (start, pending, late) = host.oilpan_number_counts_for_test();
        assert_eq!(pending, 0);
        let before = host.dom_host().dom().nodes().len();
        host.fragment_nodes(document).parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    // The eager element starts the next page and registers its
                    // text before article gains any pending children.
                    parser.start("article", &[]);
                    parser.start("em", &[("class", "indexed")]);
                    parser.text("head");
                    parser.end();
                    for _ in 0..300 {
                        parser.start("b", &[]);
                        parser.text("content");
                        parser.end();
                    }
                    parser.end();
                }
            ));
        });
        let dom = host.dom_host().dom();
        let high = start + 2;
        assert_eq!(host.oilpan_number_counts_for_test(), (high, 601, late));
        assert_eq!(dom.nodes().len(), before + 603);
        let article = dom.node_ref(root).unwrap().first_child().unwrap();
        let eager = article.first_child().unwrap();
        let first = eager.next_sibling().unwrap();
        let middle = article.children().nth(151).unwrap();
        assert_eq!(eager.id().index(), start + 1);
        assert_eq!(dom.count_html_elements(&["b"]), 300);
        assert_eq!(dom.len(), high);

        let mut stream = dom.nodes();
        assert_eq!(stream.by_ref().take(before + 2).count(), before + 2);
        let mut ids = vec![stream.next().unwrap().id()];
        assert_eq!(ids[0], first.existing_id().unwrap());
        assert!(first.first_child().unwrap().existing_id().is_none());
        assert_eq!(dom.len(), high + 1);
        let text = middle.first_child().unwrap();
        assert_eq!(text.id().index(), high + 2);
        assert_eq!(middle.existing_id().unwrap().index(), high + 1);
        assert!(middle.previous_sibling().unwrap().existing_id().is_none());
        assert!(middle.next_sibling().unwrap().existing_id().is_none());
        assert!(eager.first_child().unwrap().existing_id().is_none());
        assert_eq!(stream.len(), 600);
        let mut copy = stream.iter();
        ids.extend(stream.map(Node::id));
        assert_eq!(ids.len(), 601);
        assert!(ids.iter().enumerate().all(|(n, id)| id.index() == high + n));
        assert_eq!(copy.next_back().unwrap().id(), *ids.last().unwrap());
        assert_eq!(copy.map(Node::id).collect::<Vec<_>>(), ids[1..600]);
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 601, 0, late + 601)
        );
        let snapshot = dom.clone();
        assert_eq!(snapshot.nodes().len(), before + 603);
        assert_eq!(snapshot.first_child(middle.id()), Some(text.id()));
        assert_eq!(
            snapshot.text_content(root).unwrap(),
            format!("head{}", "content".repeat(300))
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_full_pending_group_starts_independent_owners_below_unnumbered_parents() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: Exclusive synchronous callback, with no JS or nested DOM access.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let root = host.dom_host_mut().create_document_fragment();
        let (start, pending, late) = host.oilpan_number_counts_for_test();
        assert_eq!(pending, 0);
        let capacity = usize::from(u16::MAX);
        let before = host.dom_host().dom().nodes().len();
        host.fragment_nodes(document).parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    parser.start("article", &[]);
                    parser.start("span", &[]);
                    parser.start("i", &[]);
                    for _ in 0..capacity - 2 {
                        parser.start("br", &[]);
                    }
                    for tag in ["em", "strong"] {
                        parser.start(tag, &[]);
                        parser.text("tail");
                        parser.end();
                    }
                    parser.end();
                    parser.end();
                    parser.end();
                }
            ));
        });
        let dom = host.dom_host().dom();
        let high = start + 3;
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high, capacity + 2, late)
        );
        assert_eq!(dom.nodes().len(), before + capacity + 5);
        let article = dom.node_ref(root).unwrap().first_child().unwrap();
        let span = article.first_child().unwrap();
        let inner = span.first_child().unwrap();
        let first = inner.first_child().unwrap();
        let strong = inner.last_child().unwrap();
        let em = strong.previous_sibling().unwrap();
        assert_eq!(em.existing_id().unwrap().index(), start + 1);
        assert_eq!(strong.existing_id().unwrap().index(), start + 2);
        assert_eq!(strong.first_child().unwrap().id().index(), high);
        assert!(strong.parent().unwrap().same_node(inner));
        assert!(span.existing_id().is_none());
        assert!(inner.existing_id().is_none());
        assert!(first.existing_id().is_none());
        assert_eq!(first.id().index(), high + 3);
        assert_eq!(span.existing_id().unwrap().index(), high + 1);
        assert_eq!(inner.existing_id().unwrap().index(), high + 2);
        assert!(first.next_sibling().unwrap().existing_id().is_none());
        assert!(em.first_child().unwrap().existing_id().is_none());
        assert_eq!(dom.nodes().len(), before + capacity + 5);
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 4, capacity - 2, late + 4)
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_snapshot_and_unwind_close_pending_branches_on_both_sides_of_indexed_nodes() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: The deliberate parser unwind is caught inside this native callback.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let root = host.dom_host_mut().create_document_fragment();
        let parse = host.fragment_nodes(document);
        let mut original = None;
        let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            parse.parse(|| {
                ParserFragment::build(host.dom_host_mut(), root, document, |parser| {
                    parser.start("article", &[]);
                    for (index, text) in ["first", "second"].into_iter().enumerate() {
                        parser.start("span", &[]);
                        parser.start("br", &[]);
                        parser.start("i", &[("class", "indexed")]);
                        parser.start("q", &[]);
                        parser.text(text);
                        if index == 1 {
                            panic!("unwind while two independent branches are still open");
                        }
                        original = Some(parser.snapshot_for_test());
                        parser.end();
                        parser.end();
                        parser.end();
                    }
                });
            });
        }));
        assert!(failure.is_err());
        let original = original.unwrap();
        let dom = host.dom_host().dom();
        let article = original.first_child(root).unwrap();
        assert_eq!(original.text_content(article).as_deref(), Some("first"));
        assert_eq!(host.oilpan_number_counts_for_test().1, 4);
        let snapshot = dom.clone();
        assert_eq!(host.oilpan_number_counts_for_test().1, 0);
        assert_eq!(snapshot.len(), original.len() + 5);
        assert_eq!(
            snapshot.text_content(article).as_deref(),
            Some("firstsecond")
        );
        assert_eq!(snapshot.first_child(article), original.first_child(article));
        assert_eq!(original.text_content(article).as_deref(), Some("first"));
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_named_index_exports_all_matching_paths_and_no_unrelated_siblings() {
    use moli_dom::native::ParserFragment;
    let mut vm = detached_vm();
    vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
        // SAFETY: The DOM is only observed after synchronous construction.
        let host = unsafe { &mut *host };
        let document = host.document_handle();
        let root = host.dom_host_mut().create_document_fragment();
        let (start, pending, late) = host.oilpan_number_counts_for_test();
        assert_eq!(pending, 0);
        host.fragment_nodes(document).parse(|| {
            assert!(ParserFragment::build(
                host.dom_host_mut(),
                root,
                document,
                |parser| {
                    parser.start("article", &[]);
                    for _ in 0..140 {
                        parser.start("span", &[]);
                        for tag in ["i", "b", "q", "b"] {
                            parser.start(tag, &[]);
                            parser.text("data");
                            parser.end();
                        }
                        parser.end();
                    }
                    parser.end();
                }
            ));
        });
        let dom = host.dom_host().dom();
        let high = start + 1;
        assert_eq!(host.oilpan_number_counts_for_test(), (high, 140 * 9, late));
        assert_eq!(dom.count_html_elements(&["b", "q"]), 420);
        assert!(!host.dom_host().has_html_element_candidates("mark"));
        assert_eq!(dom.len(), high);
        let matches = host
            .dom_host()
            .html_elements_by_local_name_in_shadow_including_subtree(root, "b");
        assert_eq!(matches.len(), 280);
        assert_eq!(
            host.oilpan_number_counts_for_test(),
            (high + 420, 140 * 6, late + 420)
        );
        let article = dom.node_ref(root).unwrap().first_child().unwrap();
        for span in article.children() {
            assert!(span.existing_id().is_some());
            for (i, child) in span.children().enumerate() {
                assert_eq!(child.existing_id().is_some(), i % 2 == 1);
                assert!(child.first_child().unwrap().existing_id().is_none());
            }
        }
        assert_eq!(dom.len(), high + 420);
        Ok(())
    })
    .unwrap();
}

#[test]
fn oilpan_unissued_middle_sibling_keeps_its_wrapper_through_gc_splices_and_adoption() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const box = document.createElement("div");
        box.innerHTML = "<article><b>a</b><i>b</i><q>c</q><em>d</em><span>e</span></article>";
        const article = box.firstChild;
        const middle = article.firstChild.nextSibling.nextSibling;
        middle.saved = 41;
        globalThis.text = middle.firstChild;
        text.saved = 42;
        return text.data === "c" && text.parentNode === middle &&
            middle.nextSibling.firstChild.data === "d" &&
            middle.previousSibling.firstChild.data === "b";
    })()"#
        )
        .unwrap(),
        "true"
    );
    let first = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!((first.1, first.2), (11, 0));
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        first
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
        const middle = text.parentNode;
        const article = middle.parentNode;
        const previous = middle.previousSibling;
        const next = middle.nextSibling;
        const anchor = article.firstChild;
        const observer = new MutationObserver(() => {});
        observer.observe(article, {childList: true});
        article.insertBefore(middle, anchor);
        const records = observer.takeRecords();
        observer.disconnect();
        if (records.length !== 2 || records[0].removedNodes[0] !== middle ||
            records[0].previousSibling !== previous || records[0].nextSibling !== next ||
            records[1].addedNodes[0] !== middle || records[1].nextSibling !== anchor ||
            records[1].previousSibling !== null || previous.nextSibling !== next ||
            next.previousSibling !== previous || article.textContent !== "cabde") return false;
        const fragment = document.createDocumentFragment();
        fragment.append("x", "y");
        article.insertBefore(fragment, article.lastChild);
        if (article.textContent !== "cabdxye" || fragment.firstChild !== null) return false;
        const foreign = document.implementation.createHTMLDocument("");
        foreign.body.appendChild(article);
        return text === middle.firstChild && text.ownerDocument === foreign &&
            previous.ownerDocument === foreign && next.firstChild.ownerDocument === foreign &&
            middle.saved === 41 && text.saved === 42;
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const article = text.parentNode.parentNode;
        document.body.appendChild(article);
        return article.textContent === "cabdxye" && article.firstChild.firstChild === text &&
            text.parentNode.saved === 41 && text.saved === 42 &&
            text.ownerDocument === document && text.isConnected;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_pending_sibling_counts_disappear_with_mixed_weak_owners_without_issuing_ids() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = vm.moli_memory_counters().dom;
    vm.eval(
        r#"globalThis.rows = Array.from({length: 48}, () => {
        const box = document.createElement("div");
        box.innerHTML = "<article><i>a</i><b>b</b><q>c</q></article>";
        const selected = box.firstChild.firstChild.nextSibling;
        selected.setAttribute("data-issued", "yes");
        selected.firstChild.back = box;
        return selected;
    }); void 0"#,
    )
    .unwrap();
    let (high, pending, late) = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!((pending, late), (48 * 5, 48 * 2));
    vm.eval("rows = null").unwrap();
    vm.renderer_document_isolate
        .with_renderer_document_isolate_mut(|isolate| {
            if PRECISE_GC.get() == Some(&true) {
                // SAFETY: The JS turn is complete and no heap pointers are on the stack.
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
    {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let visible = crate::script_vm::moli_dom_memory_counters(&host);
        let texts = visible.text_node_count - baseline.text_node_count;
        assert!(texts < 48 * 3);
        assert_eq!(texts % 3, 0);
        assert_eq!(visible.node_count, dom.nodes().len());
        let surviving = (texts / 3) * 5;
        assert_eq!(dom.indexed_nodes().count() + surviving, visible.node_count);
        assert_eq!(dom.len(), high);
        let snapshot = dom.clone();
        assert_eq!(snapshot.len(), high + surviving);
        assert_eq!(snapshot.nodes().len(), visible.node_count);
        assert_eq!(host.oilpan_number_counts_for_test().2, late + surviving);
    }
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test().1,
        0
    );
}
