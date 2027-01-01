use super::*;

#[test]
fn oilpan_view_descriptors_follow_the_source_across_worlds_and_gc() {
    fn count(vm: &ScriptVm) -> usize {
        vm._context_host.borrow().view_reflector_count_for_test()
    }

    let mut vm = detached_vm();
    let world = vm.create_isolated_world("node-views", false).unwrap();
    let baseline = count(&vm);
    vm.eval(
        r#"(() => {
            globalThis.churnViews = () => {
                for (let i = 0; i < 64; ++i) {
                    const item = document.createElement('article');
                    if (item.classList.length !== 0) throw new Error('stale token list');
                    void item.dataset;
                    void item.style;
                    void item.part;
                    getComputedStyle(item);
                }
            };
            churnViews();
            const el = document.body.appendChild(document.createElement('div'));
            el.id = 'views';
            el.className = 'product';
            el.dataset.stock = 'yes';
            el.classList.marker = 'main';
            globalThis.viewOwner = new WeakRef(el);
            globalThis.savedViews = [el.classList, el.dataset, el.style, el.part, getComputedStyle(el)];
        })()"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"(() => {
                const el = document.getElementById('views');
                if (el.classList.marker !== undefined) return false;
                globalThis.savedTokens = el.classList;
                savedTokens.marker = 'isolated';
                el.dataset.stock = 'changed';
                el.remove();
                return true;
            })()"#
        )
        .unwrap(),
        "true"
    );
    // First move the saved views over dead entries, then reuse those slots.
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
        assert_eq!(count(&vm), baseline + 5);
        assert_eq!(
            vm.eval(
                r#"(() => {
                    const el = viewOwner.deref();
                    const [tokens, data, style, part, computed] = savedViews;
                    return tokens === el.classList && tokens.marker === 'main' &&
                        data === el.dataset && data.stock === 'changed' &&
                        style === el.style && part === el.part && computed !== getComputedStyle(el) &&
                        typeof computed.getPropertyValue('color') === 'string';
                })()"#
            )
            .unwrap(),
            "true"
        );
        vm.eval("churnViews()").unwrap();
    }
    vm.eval("savedViews = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(count(&vm), baseline + 5);
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "savedTokens.contains('product') && savedTokens.marker === 'isolated'"
        )
        .unwrap(),
        "true"
    );
    vm.eval_in_isolated_context(world, "savedTokens = null")
        .unwrap();
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(vm.eval("!viewOwner.deref()").unwrap(), "true");
    assert_eq!(count(&vm), baseline);
}

#[test]
fn oilpan_live_collections_keep_the_owner_then_release_the_cycle() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
            const owner = document.createElement('section');
            owner.innerHTML = '<span>one</span><b>two</b>';
            owner.children.marker = 13;
            owner.childNodes.marker = 27;
            owner.getElementsByTagName('span').marker = 42;
            globalThis.ownerRef = new WeakRef(owner);
            globalThis.keep = owner.children;
            globalThis.listRef = new WeakRef(keep);
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const owner = ownerRef.deref();
                if (owner !== keep[0].parentNode || owner.children !== keep) return false;
                if (owner.childNodes.marker !== 27 ||
                    owner.getElementsByTagName('span').marker !== 42) return false;
                owner.appendChild(document.createElement('i'));
                globalThis.heldOwner = owner;
                keep = null;
                return owner.children.length === 3 && owner.children[2].localName === 'i';
            })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("heldOwner.children === listRef.deref() && heldOwner.children.marker === 13")
            .unwrap(),
        "true"
    );
    vm.eval("heldOwner = null").unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!ownerRef.deref() && !listRef.deref()").unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn oilpan_isolated_live_lists_trace_their_owner_until_last_use() {
    let mut vm = detached_vm();
    vm.eval("document.body.children.marker = 'main'").unwrap();
    let world = vm
        .create_isolated_world("isolated-live-lists", false)
        .unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"(() => {
            if (document.body.children.marker !== undefined) return false;
            document.body.children.marker = 'isolated';
            return true;
        })()"#
        )
        .unwrap(),
        "true"
    );
    let baseline = live_nodes(&vm);
    vm.eval_in_isolated_context(
        world,
        r#"(() => {
        const owner = document.createElement('section');
        owner.append(document.createElement('span'));
        owner.childNodes.marker = 27;
        globalThis.ownerRef = new WeakRef(owner);
        globalThis.onlyList = owner.children;
        globalThis.listRef = new WeakRef(onlyList);
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"(() => {
            const owner = onlyList[0].parentNode;
            if (owner !== ownerRef.deref() || owner.children !== onlyList ||
                owner.childNodes.marker !== 27) return false;
            owner.append(document.createElement('b'));
            if (onlyList.item(1).localName !== 'b') return false;
            onlyList = null;
            return document.body.children.marker === 'isolated';
        })()"#
        )
        .unwrap(),
        "true"
    );
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval_in_isolated_context(world, "!ownerRef.deref() && !listRef.deref()")
            .unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), baseline);

    // The connected body survives the isolated world. Its cached view
    // must release the retiring realm without touching another world's view.
    let context = &vm
        .page_isolated_world_contexts
        .context(world)
        .unwrap()
        .context as *const _;
    let weak = vm
        .with_context_scope_by_ptr_and_checkpoint_for_test(context, |scope, _| {
            let context = scope.get_current_context();
            Ok(v8::Weak::new(scope, context))
        })
        .unwrap();
    vm.destroy_isolated_world_context(world);
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert!(weak.is_empty());
    assert_eq!(vm.eval("document.body.children.marker").unwrap(), "main");
}

#[test]
fn oilpan_live_queries_survive_compaction_and_slot_reuse() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const old = document.createElement('div');
            old.append(document.createElement('b'));
            globalThis.expired = new WeakRef(old.children);
            const second = document.createElement('div');
            second.append(document.createElement('i'));
            globalThis.kept = second.children;
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const third = document.createElement('span');
                third.append(document.createElement('b'));
                return !expired.deref() && third.children[0].localName === 'b' &&
                    kept[0].localName === 'i' && kept[0].parentNode.children === kept;
            })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_fresh_named_results_hold_the_owner_only_while_observed() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            document.body.innerHTML = '<form><input name="pair"><input name="pair"></form>';
            const controls = document.body.firstChild.elements;
            globalThis.kept = controls.namedItem('pair');
            globalThis.expired = new WeakRef(controls.namedItem('pair'));
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!expired.deref() && kept.length === 2 && kept[1].name === 'pair'")
            .unwrap(),
        "true"
    );
    vm.eval("document.body.firstChild.lastChild.remove()")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("kept.length").unwrap(), "1");
}

#[test]
fn oilpan_child_lists_invalidate_single_hits_misses_and_full_snapshots() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const owner = document.createElement('div');
                owner.innerHTML = 'text<!--x--><i></i>more<b></b>';
                const elements = owner.children, nodes = owner.childNodes;
                if (elements[1].localName !== 'b' || nodes.item(1).nodeType !== 8) return 'filter';
                if (elements.item(1) !== elements[1] || nodes[2] !== elements[0]) return 'snapshot';
                owner.replaceChildren(document.createTextNode('a'));
                if (elements[0] !== undefined || 0 in elements || elements.item(0) !== null) return 'miss';
                const span = document.createElement('span');
                owner.append(span);
                if (!(0 in elements) || Object.getOwnPropertyDescriptor(elements, '0').value !== span)
                    return 'updated';
                if (nodes[4294967294] !== undefined || nodes.item(-1) !== null) return 'range';
                if (nodes.length !== 2 || nodes[1] !== span) return 'promote';
                span.remove();
                return elements.length === 0 && nodes[1] === undefined ? 'ok' : 'remove';
            })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn oilpan_replace_all_keeps_unread_removed_siblings_independent_across_gc() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            globalThis.root = document.body.appendChild(document.createElement('section'));
            root.innerHTML = Array.from({length: 513}, (_, i) => '<p><b>' + i + '</b></p>').join('');
            globalThis.live = root.children;
            globalThis.kept = live[256];
            kept.firstChild.marker = 'middle';
            const observer = new MutationObserver(() => {});
            observer.observe(root, {childList: true});
            root.replaceChildren(kept);
            const records = observer.takeRecords();
            observer.disconnect();
            if (records.length !== 1 || records[0].previousSibling || records[0].nextSibling ||
                records[0].addedNodes.length !== 1 || records[0].addedNodes[0] !== kept)
                throw new Error('expected one replace-all record');
            globalThis.removed = records[0].removedNodes;
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                if (removed.length !== 513 || live.length !== 1 || live[0] !== kept ||
                    kept !== removed[256] || kept.firstChild.marker !== 'middle') return 'identity';
                for (let i = 0; i < removed.length; ++i) {
                    const node = removed[i];
                    if (node.previousSibling || node.nextSibling || node.isConnected !== (node === kept) ||
                        node.parentNode !== (node === kept ? root : null) ||
                        node.firstChild.parentNode !== node || node.textContent !== String(i))
                        return 'broken links at ' + i;
                }
                root.replaceChildren(removed[512], removed[0]);
                return 'ok';
            })()"#
        )
        .unwrap(),
        "ok"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("live.length === 2 && live[0] === removed[512] && live[1] === removed[0] && !kept.parentNode")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_static_lists_retain_unread_nodes_and_release_expando_cycles() {
    for (size, isolated) in [(1, false), (2, false), (65, false), (1, true), (65, true)] {
        let mut vm = detached_vm();
        let world = isolated.then(|| {
            vm.create_isolated_world("isolated-snapshots", false)
                .unwrap()
        });
        let eval = |vm: &mut ScriptVm, source: &str| match world {
            Some(world) => vm.eval_in_isolated_context(world, source),
            None => vm.eval(source),
        };
        eval(&mut vm, "void document.body").unwrap();
        let baseline = live_nodes(&vm);
        let context = match world {
            Some(world) => {
                &vm.page_isolated_world_contexts
                    .context(world)
                    .unwrap()
                    .context as *const _
            }
            None => vm.ensure_main_world().unwrap().context_ptr(),
        };
        vm.with_context_scope_by_ptr_and_checkpoint_for_test(context, |scope, host| {
            let dom = unsafe { &mut *host }.dom_host_mut();
            let nodes: Arc<[DomHandle]> = (0..size)
                .map(|_| {
                    dom.create_element_ns(Some("http://www.w3.org/1999/xhtml"), "span")
                        .unwrap()
                })
                .collect();
            let list = build_static_handle_node_list_wrapper(scope, host, Some(&nodes));
            let global = scope.get_current_context().global(scope);
            let key = crate::util::v8str(scope, "snapshot");
            assert_eq!(global.set(scope, key.into(), list.into()), Some(true));
            Ok(())
        })
        .unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(live_nodes(&vm), baseline + size);
        assert_eq!(
            eval(&mut vm,
                r#"(() => {
                    if (!Array.from(snapshot).every(node => node.localName === 'span')) return false;
                    snapshot[0].view = snapshot;
                    globalThis.nodeRef = new WeakRef(snapshot[0]);
                    globalThis.listRef = new WeakRef(snapshot);
                    snapshot = null;
                    return true;
                })()"#
            )
            .unwrap(),
            "true"
        );
        collect_at_boundary(&mut vm);
        collect_at_boundary(&mut vm);
        assert_eq!(
            eval(&mut vm, "!listRef.deref() && !nodeRef.deref()").unwrap(),
            "true"
        );
        assert_eq!(
            live_nodes(&vm),
            baseline,
            "snapshot size {size}, isolated={isolated}"
        );
    }
}

#[test]
fn oilpan_child_lists_follow_the_owner_without_global_descriptor_slots() {
    let mut vm = detached_vm();
    let registered = |vm: &mut ScriptVm| {
        vm.with_default_context_scope_and_checkpoint_for_test(|_, host| {
            Ok(unsafe { &*host }.registered_live_collections_for_test())
        })
        .unwrap()
    };
    let before = registered(&mut vm);
    vm.eval(
        r#"
        globalThis.rows = Array.from({length: 160}, (_, index) => {
            const owner = document.createElement("div");
            owner.innerHTML = "<i>abc</i><b>def</b>";
            const a = owner.children, b = owner.childNodes;
            a.mark = b.mark = index;
            return [owner, a, b];
        });
        void 0
    "#,
    )
    .unwrap();
    assert_eq!(registered(&mut vm), before);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(r#"rows.every(([owner, a, b], i) => {
            if (owner.children !== a || owner.childNodes !== b || a.mark !== i || b.mark !== i) return false;
            const last = owner.lastChild;
            if (a[1] !== last || b.item(1) !== last || a.length !== 2 || b.length !== 2) return false;
            const gap = Array.from({length: 16}, () => document.createTextNode("gap"));
            owner.prepend(...gap);
            if (a.item(1) !== last || b[17] !== last || a[2] !== undefined || b[2] !== gap[2]) return false;
            last.id = "chosen";
            if (a.chosen !== last || a.namedItem("chosen") !== last) return false;
            owner.replaceChildren(last);
            return a.item(0) === last && b[0] === last && a.item(1) === null && b.length === 1;
        })"#).unwrap(),
        "true"
    );
    assert_eq!(registered(&mut vm), before);
    vm.eval("globalThis.classView = rows[0][0].getElementsByClassName('x'); void 0")
        .unwrap();
    assert_eq!(registered(&mut vm), (before.0 + 1, before.1 + 1));
    vm.eval("rows = classView = null").unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(registered(&mut vm), before);
}

#[test]
fn oilpan_type_queries_follow_the_light_tree_in_preorder_and_stop_at_the_root() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"(() => {
                const box = document.createElement('div');
                box.innerHTML = '<section>text<!-- skip --><div><a><b></b></a></div><a></a></section><section><a></a></section>';
                const root = box.firstElementChild;
                const first = root.firstElementChild.firstElementChild;
                const last = root.lastElementChild;
                const other = document.createElementNS('http://www.w3.org/2000/svg', 'a');
                root.insertBefore(other, last);
                root.attachShadow({mode: 'open'}).innerHTML = '<a></a>';
                if (root.querySelector('section') !== null || root.querySelectorAll('section').length)
                    return 'root or sibling';
                const names = Array.from(root.querySelectorAll('*'), n => n.localName);
                if (names.join() !== 'div,a,b,a,a') return 'preorder ' + names;
                const hits = root.querySelectorAll('a');
                if (root.querySelector('a') !== first || hits.length !== 3) return 'first';
                box.appendChild(root.firstElementChild);
                if (root.querySelector('a') !== other || root.querySelectorAll('a').length !== 2)
                    return 'moved subtree';
                if (hits[0] !== first || hits[1] !== other || hits[2] !== last) return 'snapshot';
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn oilpan_selector_snapshot_defers_wrappers_and_owns_no_registered_slice() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.root = document.createElement('section');
           root.innerHTML = '<i class="small"></i>'.repeat(63) + '<i></i>'.repeat(2049);
           void 0"#,
    )
    .unwrap();
    let counts = |vm: &mut ScriptVm| {
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            let cache =
                crate::native_bridge::identity::retain_context_wrapper_cache_for_test(scope);
            let runtime = crate::common_runtime::CommonRuntimeState::from_scope(scope).unwrap();
            Ok((cache.inline_node_count(), runtime.finalizer_count()))
        })
        .unwrap()
    };
    let baseline = counts(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
              globalThis.empty = root.querySelectorAll('span');
              globalThis.single = root.querySelectorAll(':first-child');
              globalThis.small = root.querySelectorAll('.small');
              globalThis.large = root.querySelectorAll('i');
              return [empty.length, single.length, small.length, large.length].join();
            })()"#,
        )
        .unwrap(),
        "0,1,63,2112"
    );
    assert_eq!(counts(&mut vm), baseline);
    assert_eq!(
        vm.eval(
            r#"single[0] === small[0] && large.item(0) === small[0] &&
               small[32] === large[32] && small[32] !== large[0]"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&mut vm).0, baseline.0 + 2);
    // Searching for a materialized node does not materialize other items.
    let before = counts(&mut vm);
    assert_eq!(
        vm.eval(
            r#"Array.prototype.indexOf.call(large, small[32]) === 32 &&
               Array.prototype.indexOf.call(large, small[32], 33) === -1"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&mut vm), before);
}

#[test]
fn oilpan_selector_snapshot_keeps_unread_radix_blocks_across_gc_and_releases_cycles() {
    for isolated in [false, true] {
        let mut vm = detached_vm();
        let world = isolated.then(|| vm.create_isolated_world("selector-blocks", false).unwrap());
        let eval = |vm: &mut ScriptVm, source: &str| match world {
            Some(world) => vm.eval_in_isolated_context(world, source),
            None => vm.eval(source),
        };
        eval(&mut vm, "void document.body").unwrap();
        let baseline = live_nodes(&vm);
        eval(
            &mut vm,
            r#"(() => {
                const root = document.createElement('section');
                root.innerHTML = Array.from({length: 2057}, (_, i) =>
                    '<i data-pos="' + i + '"></i>').join('');
                globalThis.snapshot = root.querySelectorAll(':scope > i');
                snapshot[32].expando = snapshot;
                globalThis.listRef = new WeakRef(snapshot);
                globalThis.nodeRef = new WeakRef(snapshot[32]);
                root.replaceChildren();
            })()"#,
        )
        .unwrap();
        collect_at_boundary(&mut vm);
        assert_eq!(live_nodes(&vm), baseline + 2057);
        assert_eq!(
            eval(&mut vm, r#"(() => {
                for (const index of [2056, 2048, 2047, 1025, 1024, 1023, 1000, 64, 33, 32, 31, 1, 0]) {
                    const node = snapshot[index];
                    if (!node || node.getAttribute('data-pos') !== String(index) ||
                        node.parentNode !== null || node !== snapshot.item(index) ||
                        node !== Object.getOwnPropertyDescriptor(snapshot, index).value)
                        return 'index ' + index;
                }
                if (snapshot.length !== 2057 || snapshot.item(2057) !== null ||
                    snapshot[2057] !== undefined || snapshot[32] !== nodeRef.deref() ||
                    snapshot[32].expando !== snapshot) return 'identity';
                snapshot = null;
                return 'ok';
            })()"#).unwrap(),
            "ok"
        );
        collect_at_boundary(&mut vm);
        collect_at_boundary(&mut vm);
        assert_eq!(
            eval(&mut vm, "!nodeRef.deref() && !listRef.deref()").unwrap(),
            "true"
        );
        assert_eq!(live_nodes(&vm), baseline, "isolated={isolated}");
    }
}

#[test]
fn inherited_indices_can_be_shadowed_without_changing_the_collection() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"(() => {
        'use strict';
        const parsed = new DOMParser().parseFromString('<p></p>', 'text/html');
        for (const doc of [document, parsed, document.implementation.createHTMLDocument('')]) {
            const root = doc.createElement('div');
            root.innerHTML = '<i></i>';
            const first = root.firstChild;
            const lists = [root.children, root.childNodes, root.getElementsByTagName('i')];
            if (doc === document) lists.push(root.querySelectorAll('i'));
            for (const list of lists) {
                const derived = Object.create(list);
                if (derived[0] !== first) return 'inherited read';
                derived[0] = 'own';
                if (!Object.hasOwn(derived, 0) || derived[0] !== 'own') return 'own index';
                const descriptor = Object.getOwnPropertyDescriptor(list, 0);
                if (list[0] !== first || descriptor.value !== first || descriptor.writable)
                    return 'original index';
                try { list[0] = null; return 'strict write'; }
                catch (error) { if (!(error instanceof TypeError)) throw error; }
            }
        }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn oilpan_selector_snapshot_rejects_index_writes_without_executing_getters() {
    let mut vm = detached_vm();
    let result = vm.eval(r#"(() => {
        const root = document.createElement('section');
        const throws = callback => {
            try { callback(); } catch (error) { return error instanceof TypeError; }
            return false;
        };
        let traps = 0;
        const trap = () => { ++traps; throw Error('public property'); };
        for (const size of [0, 1, 2, 31, 32, 33, 1024, 1025]) {
            root.innerHTML = '<i></i>'.repeat(size);
            const list = root.querySelectorAll(':scope > i');
            const first = root.firstChild;
            const descriptor = Object.getOwnPropertyDescriptor(list, '0');
            if (size ? (!descriptor || descriptor.value !== first || descriptor.writable ||
                        !descriptor.enumerable || !descriptor.configurable) : descriptor !== undefined)
                return 'descriptor ' + size;
            // Silent operations leave the immutable list unchanged and
            // never invoke a user-provided descriptor or prototype setter.
            if (!Reflect.set(list, 0, null) || !Reflect.set(list, 2048, null) ||
                !Reflect.defineProperty(list, 0, {get: trap}) ||
                !Reflect.defineProperty(list, 2048, {value: null})) return 'silent ' + size;
            if (!throws(() => { 'use strict'; list[0] = null; }) ||
                !throws(() => Object.defineProperty(list, 0, {get: trap}))) return 'strict ' + size;
            list[0] = null;
            if (Reflect.deleteProperty(list, '0') !== (size === 0) ||
                !Reflect.deleteProperty(list, 2048) || Object.keys(list).length !== size ||
                (0 in list) !== (size !== 0) || 2048 in list) return 'keys ' + size;
            if (list[0] !== (first || undefined) || list.item(0) !== first ||
                list[2048] !== undefined || list.item(2048) !== null) return 'read ' + size;
            Object.defineProperty(list, 'length', { get: trap });
            Object.defineProperty(list, 'item', { get: trap });
            const item = NodeList.prototype.item;
            const actual = item.call(list, {valueOf() { root.replaceChildren(); return 0; }});
            if (actual !== first || item.call(list, 2048) !== null || traps) return 'reentry ' + size;
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn oilpan_selector_snapshot_keeps_the_receiver_realm_after_frame_removal() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const frame = document.body.appendChild(document.createElement('iframe'));
        const other = frame.contentWindow;
        const owner = other.document.body;
        owner.innerHTML = '<i></i>'.repeat(33);
        globalThis.retained = Element.prototype.querySelectorAll.call(owner, 'i');
        globalThis.retainedPrototype = other.NodeList.prototype;
        globalThis.first = retained[0];
        first.expando = 39;
        owner.replaceChildren();
        frame.remove();
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"Object.getPrototypeOf(retained) === retainedPrototype &&
        retained.length === 33 && retained[0] === first && first.expando === 39 &&
        retained[32].parentNode === null && retained[32].localName === "i" &&
        NodeList.prototype.item.call(retained, 32) === retained[32] &&
        Array.prototype.indexOf.call(retained, first) === 0 &&
        Array.prototype.indexOf.call(retained, retained[32], 1) === 32 &&
        Array.prototype.indexOf.call(retained, new Proxy(first, {})) === -1"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_index_of_respects_start_length_and_inherited_properties() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const root = document.createElement('section');
            const indexOf = Array.prototype.indexOf;
            for (const n of [0, 1, 31, 32, 33, 1023, 1024, 1025]) {
                root.innerHTML = '<i></i>'.repeat(n);
                const list = root.querySelectorAll('i');
                const last = root.lastElementChild;
                root.replaceChildren();
                if (indexOf.call(list, last) !== n - 1 ||
                    indexOf.call(list, last, -1) !== n - 1 ||
                    indexOf.call(list, last, n) !== -1 ||
                    indexOf.call(list, last, -Infinity) !== n - 1 ||
                    indexOf.call(list, last, Infinity) !== -1 ||
                    indexOf.call(list, undefined) !== -1) return 'range ' + n;
                if (last && indexOf.call(list, new Proxy(last, {})) !== -1) return 'proxy ' + n;
                let trace = '';
                Object.defineProperty(list, 'length', {configurable: true,
                    get() { trace += 'L'; return Math.floor(n / 2); }});
                const start = {valueOf() { trace += 'I'; return -1; }};
                if (indexOf.call(list, last, start) !== -1 ||
                    trace !== (n < 2 ? 'L' : 'LI')) return 'order ' + n;
                const proto = Object.create(NodeList.prototype);
                Object.setPrototypeOf(list, proto);
                Object.defineProperty(list, 'length', {value: n + 5});
                Object.defineProperty(proto, n + 1, {
                    get() { trace += 'P'; return 'tail'; }
                });
                trace = '';
                if (indexOf.call(list, 'tail') !== n + 1 ||
                    indexOf.call(list, 'tail', n + 3) !== -1 ||
                    trace !== 'P') return 'tail ' + n;
            }
            const doc = document.implementation.createHTMLDocument('detached');
            doc.body.innerHTML = '<b></b><b></b><b></b>';
            const other = doc.querySelectorAll('b'), second = other[1];
            const child = Object.create(other);
            Object.defineProperty(child, 'length', {value: 3});
            return [indexOf.call(other, second), indexOf.call(other, second, 2),
                    indexOf.call(child, second)].join();
        })()"#,
        )
        .unwrap(),
        "1,-1,1"
    );
}

#[test]
fn oilpan_selector_first_read_of_clone_survives_gc_and_migrates_only_live_wrappers() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const root = document.createElement('section');
            root.innerHTML = '<i></i>'.repeat(33);
            const copy = root.cloneNode(true);
            document.body.append(root, copy);
            globalThis.matches = document.querySelectorAll('i');
        })()"#,
    )
    .unwrap();
    let (original, cloned) = {
        let host = vm._context_host.borrow();
        let dom = host.dom_host().dom();
        let body = dom.document_body_handle().unwrap();
        let original = dom.first_child(dom.first_child(body).unwrap()).unwrap();
        let cloned = dom.last_child(dom.last_child(body).unwrap()).unwrap();
        for id in [original, cloned] {
            assert_eq!(host.node_reflector_status_for_test(id), (false, false));
        }
        (original, cloned)
    };

    // Detach all members from one another before any wrapper exists.
    vm.eval(
        r#"document.body.firstChild.replaceChildren();
           document.body.lastChild.replaceChildren();
           document.body.replaceChildren();"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const a = matches[0], b = matches.item(65);
                if (a === b || a.parentNode || b.parentNode || a !== matches.item(0) ||
                    b !== Object.getOwnPropertyDescriptor(matches, '65').value) return false;
                a.marker = 17;
                b.marker = 23;
                globalThis.gone = new WeakRef(a);
                globalThis.held = b;
                return a instanceof HTMLElement && b.ownerDocument === document;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    {
        let host = vm._context_host.borrow();
        for id in [original, cloned] {
            assert_eq!(host.node_reflector_status_for_test(id), (false, true));
        }
    }
    assert_eq!(
        vm.eval(
            r#"(() => {
                if (matches[0].marker !== 17 || matches[65] !== held || held.marker !== 23)
                    return false;
                matches = null;
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!gone.deref() && held.marker === 23").unwrap(),
        "true"
    );
    vm.close_page_context_resources_for_context_teardown();
    let host = vm._context_host.borrow();
    assert!(!host.dom_host().has_node_heap());
    assert_eq!(
        host.node_reflector_status_for_test(original),
        (false, false)
    );
    assert_eq!(host.node_reflector_status_for_test(cloned), (true, true));
}

#[test]
fn oilpan_selector_cold_read_after_isolated_registration_preserves_each_world() {
    let mut vm = detached_vm();
    vm.eval(
        r#"document.body.innerHTML = '<i></i><i></i>';
           globalThis.matches = document.querySelectorAll('i');
           void 0"#,
    )
    .unwrap();
    let world = vm.create_isolated_world("first-read", false).unwrap();
    vm.eval_in_isolated_context(
        world,
        r#"globalThis.other = document.body.lastChild;
           other.fromIsolated = 51; void 0"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const node = matches[1];
                if (node.fromIsolated || node !== document.body.lastChild) return false;
                node.fromMain = 37;
                document.body.replaceChildren();
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("matches[1] === matches.item(1) && matches[1].fromMain === 37 && !matches[1].fromIsolated").unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "other.fromIsolated === 51 && !other.fromMain && other.parentNode === null"
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_selector_retained_list_never_reads_a_new_frame_document() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.frame = document.createElement('iframe');
           frame.srcdoc = '<i class="before"></i>'.repeat(33);
           document.body.appendChild(frame); void 0"#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    vm.eval(
        r#"globalThis.before = frame.contentDocument.querySelectorAll('i');
           globalThis.first = before[0];
           first.marker = 41;
           frame.srcdoc = '<i class="after"></i>'.repeat(33); void 0"#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const after = frame.contentDocument.querySelectorAll('i');
                const tail = NodeList.prototype.item.call(before, 32);
                return before.length === 33 && first === before[0] && first.marker === 41 &&
                    tail === before[32] && tail.className === 'before' && tail !== after[32] &&
                    after[32].className === 'after' && first !== after[0] && !after[0].marker;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn live_lists_follow_cross_page_adoption_in_their_wrapper_world() {
    for isolated in [false, true] {
        let mut vm = new_storage_test_vm("https://adopted-views.test/");
        let world = isolated.then(|| {
            vm.create_isolated_world("transferred-lists", false)
                .unwrap()
        });
        let run = |vm: &mut ScriptVm, source: &str| {
            let value = match world {
                Some(world) => vm.eval_in_isolated_context(world, source).unwrap(),
                None => vm.eval(source).unwrap(),
            };
            assert_eq!(value, "true", "isolated={isolated}, source={source}");
        };
        run(
            &mut vm,
            r#"(() => {
                const popup = window.open('about:blank');
                const other = popup.document;
                const root = document.createElement('section');
                root.innerHTML = '<span id="first"><b></b></span>';
                const first = root.firstChild;
                const read = () => [root.children, root.childNodes,
                    root.getElementsByTagName('span'), root.getElementsByClassName('hit'),
                    first.children, root.getElementsByTagNameNS('http://www.w3.org/1999/xhtml', 'span')];
                const views = read();
                const prototypes = views.map(Object.getPrototypeOf);
                views.forEach((view, index) => { view.marker = 71 + index; });
                let last, count = 1;
                globalThis.moveToDocument = (back) => {
                    const doc = back ? document : other;
                    if (doc.adoptNode(root) !== root) return false;
                    last = doc.createElement('span');
                    last.className = 'hit';
                    root.appendChild(last);
                    ++count;
                    return root.ownerDocument === doc;
                };
                globalThis.checkViews = () =>
                    read().every((view, index) => view === views[index] &&
                        Object.getPrototypeOf(view) === prototypes[index] && view.marker === 71 + index) &&
                    views[0].length === count && views[0][count - 1] === last &&
                    views[0].namedItem('first') === first && views[0].first === first &&
                    views[1].item(count - 1) === last &&
                    Object.getOwnPropertyDescriptor(views[1], String(count - 1)).value === last &&
                    views[2].length === count && views[2].item(count - 1) === last &&
                    views[3].length === count - 1 && views[3][count - 2] === last &&
                    views[4][0] === first.firstChild &&
                    views[5].length === count && views[5][count - 1] === last;
                globalThis.reenter = () => views[0].item({
                    valueOf() { return moveToDocument(true) ? count - 1 : -1; }
                }) === last;
                globalThis.closePopup = () => popup.close();
                return moveToDocument(false) && checkViews();
            })()"#,
        );
        for operation in ["reenter()", "moveToDocument(false)", "closePopup(), true"] {
            collect_at_boundary(&mut vm);
            run(&mut vm, "checkViews()");
            run(&mut vm, operation);
        }
        collect_at_boundary(&mut vm);
        run(&mut vm, "checkViews()");
    }
}

#[test]
fn oilpan_static_indices_use_the_holder_and_item_converts_before_reading() {
    let mut vm = detached_vm();
    let result = vm.eval(r#"(() => {
        const item = NodeList.prototype.item;
        const root = document.createElement('section');
        root.innerHTML = '<i></i>'.repeat(65);
        const snapshot = root.querySelectorAll('i');
        const first = root.firstChild;
        const last = root.lastChild;
        if (snapshot.item(0) !== first || snapshot[64] !== last) return 'direct';
        if (item.call(root.childNodes, 64) !== last) return 'live receiver';
        const middle = root.children[32];
        const fake = Object.create(snapshot);
        if (fake[32] !== middle || Reflect.get(snapshot, '64', fake) !== last) return 'holder';
        try {
            item.call(fake, 0);
            return 'forged receiver';
        } catch (error) {
            if (!(error instanceof TypeError)) return 'brand error';
        }
        const trap = () => { throw Error('unexpected script'); };
        Object.defineProperty(snapshot, 'length', { get: trap });
        Object.setPrototypeOf(snapshot, { get 31() { return trap(); }, 65: 'tail' });
        if (snapshot[31] !== item.call(snapshot, 31) ||
            snapshot[65] !== 'tail' || item.call(snapshot, 65) !== null ||
            item.call(snapshot, -1) !== null || item.call(snapshot, 2 ** 32) !== first)
            return 'range';
        const descriptor = Object.getOwnPropertyDescriptor(snapshot, '32');
        if (descriptor.value !== middle || descriptor.writable || !descriptor.enumerable) return 'descriptor';
        const frame = document.body.appendChild(document.createElement('iframe'));
        const otherItem = frame.contentWindow.NodeList.prototype.item;
        if (otherItem.call(snapshot, 64) !== last) return 'realm';
        let calls = 0;
        const result = item.call(snapshot, {valueOf() {
            ++calls;
            root.replaceChildren();
            frame.remove();
            return 32;
        }});
        if (calls !== 1 || result !== middle || snapshot[32] !== result) return 'conversion';
        globalThis.staticHeld = snapshot;
        globalThis.staticMember = new WeakRef(middle);
        globalThis.staticRef = new WeakRef(snapshot);
        middle.expando = snapshot;
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const item = NodeList.prototype.item;
        const member = staticMember.deref();
        if (!member || member.expando !== staticHeld || staticHeld[32] !== member ||
            item.call(staticHeld, 32) !== member || item.call(staticHeld, 33).parentNode !== null ||
            item.call(staticHeld, 65) !== null) return 'snapshot';
        staticHeld = null;
        return 'ok';
    })()"#
        )
        .unwrap(),
        "ok"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!staticRef.deref() && !staticMember.deref()")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_static_item_ignores_inherited_indices_while_index_of_observes_them() {
    let mut vm = detached_vm();
    let result = vm.eval(r#"(() => {
        // The related document can force a short fallback to eagerly
        // materialized wrappers. Large lists keep their handle payload.
        const frame = document.body.appendChild(document.createElement('iframe'));
        const item = frame.contentWindow.NodeList.prototype.item;
        const indexOf = Array.prototype.indexOf;
        for (const size of [0, 1, 65, 1001]) {
            const root = document.createElement('div');
            root.innerHTML = '<span></span>'.repeat(size);
            const list = root.querySelectorAll('span');
            const last = root.lastChild;
            const tail = document.createElement('b');
            let reads = 0;
            const prototype = Object.create(NodeList.prototype);
            Object.defineProperty(prototype, size, {get() { ++reads; return tail; }});
            Object.setPrototypeOf(list, prototype);
            if (item.call(list, size) !== null || reads !== 0) return 'inherited item ' + size;
            if (indexOf.call(list, tail) !== -1 || reads !== 0) return 'initial range ' + size;
            Object.defineProperty(list, 'length', {configurable: true, value: size + 2});
            if (indexOf.call(list, tail, size) !== size || reads !== 1) return 'extended range ' + size;
            if (indexOf.call(list, tail, size + 1) !== -1 || reads !== 1) return 'offset ' + size;
            if (item.call(list, size) !== null || reads !== 1) return 'extended item ' + size;
            Object.defineProperty(list, 'length', {value: 0});
            if (size && (item.call(list, size - 1) !== last || indexOf.call(list, last) !== -1))
                return 'hidden member ' + size;
        }
        frame.remove();
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn oilpan_static_foreign_results_ignore_inherited_setters_and_retain_their_members() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"(() => {
        const frame = document.body.appendChild(document.createElement('iframe'));
        const query = frame.contentWindow.Element.prototype.querySelectorAll;
        const root = document.createElement('section');
        root.innerHTML = '<i></i><i></i>';
        const first = root.firstChild;
        let traps = 0;
        const trap = () => ++traps;
        Object.defineProperty(NodeList.prototype, 0, {get: trap, set: trap, configurable: true});
        Object.defineProperty(Array.prototype, 2, {get: trap, configurable: true});
        try {
            const list = query.call(root, 'i');
            if (traps || Object.getPrototypeOf(list) !== NodeList.prototype) return 'creation';
            if (list.item(2) !== null || list[2] !== undefined || traps) return 'bounds';
            if (Object.keys(list).join() !== '0,1' || !Reflect.set(list, 0, null) ||
                !Reflect.defineProperty(list, 0, {get: trap}) ||
                Reflect.deleteProperty(list, 0)) return 'keys';
            const desc = Object.getOwnPropertyDescriptor(list, '0');
            if (desc.value !== first || desc.writable || !desc.enumerable ||
                !desc.configurable || list[0] !== first || traps) return 'descriptor';
            first.extra = list;
            globalThis.savedQuery = list;
            globalThis.queryMember = new WeakRef(first);
            root.replaceChildren();
            frame.remove();
            return 'ok';
        } finally {
            delete NodeList.prototype[0];
            delete Array.prototype[2];
        }
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const first = queryMember.deref();
            if (!first || first.extra !== savedQuery || savedQuery[0] !== first ||
                savedQuery.item(1).parentNode !== null ||
                Array.prototype.indexOf.call(savedQuery, first) !== 0) return false;
            savedQuery = null;
            return true;
        })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!queryMember.deref()").unwrap(), "true");
}

#[test]
fn oilpan_array_conversion_keeps_unread_snapshot_members_and_array_realms() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const owner = document.createElement('div');
        owner.innerHTML = '<i>x</i>'.repeat(1025);
        globalThis.selected = owner.querySelectorAll('i');
        globalThis.middle = new WeakRef(selected[32]);
        owner.replaceChildren();
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const first = Array.from(selected);
        const second = [...selected];
        if (first === second || first.length !== 1025 || second.length !== 1025 ||
            first[32] !== middle.deref() || first[1024].textContent !== 'x' ||
            first.some((node, i) => node !== second[i] || node !== selected[i] ||
                node.parentNode !== null)) return 'snapshot';
        first[32] = null;
        if (second[32] !== selected[32]) return 'alias';
        const frame = document.body.appendChild(document.createElement('iframe'));
        const foreign = frame.contentWindow.Array;
        frame.contentDocument.body.innerHTML = '<b></b><b></b>';
        const list = frame.contentDocument.querySelectorAll('b');
        const node = list[1];
        for (let i = 0; i < 2; ++i) {
            const local = Array.from(list), remote = foreign.from(list);
            if (Object.getPrototypeOf(local) !== Array.prototype ||
                Object.getPrototypeOf(remote) !== foreign.prototype ||
                local[1] !== node || remote[1] !== node) return 'realm';
            frame.remove();
        }
        selected = null;
        return 'ok';
    })()"#
        )
        .unwrap(),
        "ok"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("!middle.deref()").unwrap(), "true");
}

#[test]
fn oilpan_array_conversion_observes_iterator_length_and_mapper_overrides() {
    let mut vm = detached_vm();
    assert_eq!(vm.eval(r#"(() => {
        const owner = document.createElement('div');
        owner.innerHTML = '<b></b>'.repeat(33);
        const list = owner.querySelectorAll('b');
        if (Array.from(list).length !== 33) return 'before';
        let reads = 0;
        Object.defineProperty(list, 'length', {configurable:true, get() {
            ++reads;
            return 1;
        }});
        if (Array.from(list).length !== 1 || [...list].length !== 1 || reads !== 4)
            return 'own length';
        delete list.length;
        let calls = 0;
        const mapped = Array.from(list, (item, i) => {
            if (++calls === 1) owner.replaceChildren();
            return item === list[i];
        });
        if (calls !== 33 || !mapped.every(Boolean)) return 'mapper';
        const proto = NodeList.prototype;
        const original = Object.getOwnPropertyDescriptor(proto, 'length');
        Object.defineProperty(proto, 'length', { configurable:true, get() {throw Error('length');}});
        try {
            try { [...list]; return 'missing throw'; }
            catch (e) { if (e.message !== 'length') return 'exception'; }
        } finally {
            Object.defineProperty(proto, 'length', original);
        }
        const fresh = document.querySelectorAll('i');
        if (Array.from(fresh).length !== 0) return 'empty';
        proto[Symbol.iterator] = function* () { yield 7; yield 8; };
        return Array.from(fresh).join() === '7,8' && [...list].join() === '7,8'
            ? 'ok' : 'iterator';
    })()"#).unwrap(), "ok");
}

#[test]
fn oilpan_cold_relations_and_child_lists_use_their_own_intrinsic_prototypes() {
    for isolated in [false, true] {
        let mut vm = detached_vm();
        let world = isolated.then(|| vm.create_isolated_world("cold-views", false).unwrap());
        let eval = |vm: &mut ScriptVm, source: &str| match world {
            Some(world) => vm.eval_in_isolated_context(world, source),
            None => vm.eval(source),
        };
        let result = eval(&mut vm, r#"(() => {
            const create = () => {
                const owner = document.createElement('section');
                owner.innerHTML = 'start<!--a--><i></i> gap <span></span><!--b-->end';
                return owner;
            };
            const initial = create();
            const spanProto = Object.getPrototypeOf(initial.lastElementChild);
            const views = [initial.children, initial.childNodes];
            const html = HTMLCollection.prototype;
            const nodes = NodeList.prototype;
            const names = ['HTMLSpanElement', 'HTMLCollection', 'NodeList'];
            const globals = names.map(name => Object.getOwnPropertyDescriptor(window, name));
            let owner, elements, all, last;
            try {
                for (const name of names) Object.defineProperty(window, name, {
                    configurable: true, get() { throw Error('global lookup ' + name); }
                });
                for (let pass = 0; pass < 3; ++pass) {
                    owner = create();
                    elements = owner.children;
                    all = owner.childNodes;
                    last = pass === 0 ? owner.lastElementChild :
                        pass === 1 ? elements[1] : all.item(4);
                    if (Object.getPrototypeOf(elements) !== html || Object.getPrototypeOf(all) !== nodes ||
                        Object.getPrototypeOf(last) !== spanProto || elements === views[0] ||
                        all === views[1]) return 'prototype';
                    if (elements.item(1) !== last || last !== owner.lastElementChild ||
                        last !== all[4] || elements[2] !== undefined ||
                        last.previousElementSibling !== owner.firstElementChild ||
                        owner.firstElementChild.nextElementSibling !== last ||
                        last.parentNode !== owner || last.nextSibling !== all[5]) return 'relation';
                    for (const [method, value] of [[nodes.item, elements], [html.item, all]]) {
                        try { method.call(value, 0); return 'brand'; }
                        catch (error) { if (!(error instanceof TypeError)) return 'error'; }
                    }
                }
            } finally {
                names.forEach((name, index) => Object.defineProperty(window, name, globals[index]));
            }
            last.extra = 73;
            globalThis.checkColdViews = () => {
                if (elements !== owner.children || all !== owner.childNodes ||
                    owner.lastElementChild !== last || last.extra !== 73) return 'identity';
                last.remove();
                return owner.lastElementChild === elements[0] && elements.item(1) === null &&
                    all[4].nodeType === 8 && owner.lastChild === all[5] ? 'ok' : 'stale';
            };
            return 'ok';
        })()"#).unwrap();
        assert_eq!(result, "ok", "isolated={isolated}");
        collect_at_boundary(&mut vm);
        assert_eq!(eval(&mut vm, "checkColdViews()").unwrap(), "ok");
    }
}

#[test]
fn oilpan_primary_child_lists_survive_interleaved_views_and_isolated_retirement() {
    let mut vm = detached_vm();
    vm.eval(
        r#"document.body.innerHTML = '<section id="a">one<i></i></section>' +
            '<section id="b">two<i></i></section>'"#,
    )
    .unwrap();
    let install = r#"(() => {
        const records = new Map();
        globalThis.installMixedViews = (name, world, elementsFirst) => {
            const root = document.getElementById(name);
            const tag = root.getElementsByTagName('i');
            const first = elementsFirst ? root.children : root.childNodes;
            const classes = root.getElementsByClassName('item');
            const second = elementsFirst ? root.childNodes : root.children;
            const elements = elementsFirst ? first : second;
            const nodes = elementsFirst ? second : first;
            if (elements.marker || nodes.marker) return false;
            const lists = [elements, nodes, tag, classes];
            for (let i = 0; i < lists.length; ++i) lists[i].marker = world + i;
            records.set(name, lists.map(list => new WeakRef(list)));
            for (let i = 0; i < 32; ++i) root.getElementsByClassName('other' + i);
            root.dataset.key = name;
            return true;
        };
        globalThis.verifyMixedViews = (world, changed) => {
            for (const [name, refs] of records) {
                const root = document.getElementById(name);
                const current = [root.children, root.childNodes,
                    root.getElementsByTagName('i'), root.getElementsByClassName('item')];
                if (!current.every((list, i) => list === refs[i].deref() &&
                    list.marker === world + i)) return false;
                const [elements, nodes, tag, classes] = current;
                if (elements.length !== 1 + changed || nodes.length !== 2 + changed ||
                    elements[0] !== tag[0] || elements[0] !== nodes.item(1) ||
                    tag.length !== 1 + changed || classes.length !== changed) return false;
                if (changed && (classes[0] !== elements[1] || nodes[2] !== tag.item(1))) return false;
            }
            return true;
        };
    })()"#;
    vm.eval(install).unwrap();
    assert_eq!(
        vm.eval("installMixedViews('a', 'main', true)").unwrap(),
        "true"
    );
    let world = vm.create_isolated_world("mixed-views", false).unwrap();
    vm.eval_in_isolated_context(world, install).unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "installMixedViews('a', 'other', false) && installMixedViews('b', 'other', true)"
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("installMixedViews('b', 'main', false)").unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("verifyMixedViews('main', 0)").unwrap(), "true");
    assert_eq!(
        vm.eval_in_isolated_context(world, "verifyMixedViews('other', 0)")
            .unwrap(),
        "true"
    );
    vm.eval_in_isolated_context(
        world,
        r#"['a', 'b'].forEach(name => {
        const child = document.createElement('i');
        child.className = 'item';
        document.getElementById(name).appendChild(child);
    })"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(world, "verifyMixedViews('other', 1)")
            .unwrap(),
        "true"
    );
    vm.destroy_isolated_world_context(world);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("verifyMixedViews('main', 1)").unwrap(), "true");
}

#[test]
fn oilpan_live_index_of_observes_range_conversion_dynamic_tail_and_exceptions() {
    let probe = r#"(() => {
        const find = (list, value, from) => Array.prototype.indexOf.call(list, value, from);
        for (let pass = 0; pass < 2; ++pass) {
            const owner = document.createElement('section');
            owner.innerHTML = 't<i></i><!--gap--><b></b><em></em>';
            const elements = owner.children;
            const nodes = owner.childNodes;
            const [a, b, c] = [elements[0], elements.item(1), owner.lastChild];
            const missing = document.createElement('u');
            if (find(elements, a, -Infinity) !== 0 || find(elements, b, 1.75) !== 1 ||
                find(elements, c, -1) !== 2 || find(elements, a, -2) !== -1 ||
                find(elements, c, Infinity) !== -1 || find(elements, missing, 0) !== -1 ||
                find(nodes, a, 0) !== 1 || find(nodes, b, -2) !== 3 ||
                find(nodes, owner.firstChild, 0) !== 0 || find(nodes, nodes[2], 2) !== 2 ||
                find(elements, nodes[2], 0) !== -1 ||
                find(owner.getElementsByTagName('*'), c, -1) !== 2) return 'range';

            const trace = [];
            let visible = 1;
            Object.defineProperty(elements, 'length', {configurable: true, get() {
                trace.push('length');
                return visible;
            }});
            if (find(elements, b, 0) !== -1 || find(elements, a, -1) !== 0)
                return 'shortened';
            visible = 0;
            if (find(elements, a, {valueOf() { throw Error('converted'); }}) !== -1)
                return 'zero';
            visible = 5;
            const last = document.createElement('strong');
            const sentinel = Error('tail');
            const proto = Object.create(Object.getPrototypeOf(elements), {
                1: {get() { throw Error('shadowed'); }},
                2: {get() {
                    trace.push('tail');
                    owner.appendChild(c);
                    owner.appendChild(last);
                    return b;
                }},
                4: {configurable: true, get() { throw sentinel; }}
            });
            Object.setPrototypeOf(elements, proto);
            trace.length = 0;
            const start = {valueOf() {
                trace.push('from');
                c.remove();
                return 1;
            }};
            if (find(elements, last, start) !== 3 || trace.join() !== 'length,from,tail')
                return 'mutated tail ' + trace;
            try { find(elements, missing, 3); return 'exception missing'; }
            catch (error) { if (error !== sentinel) return 'exception identity'; }
            Object.defineProperty(proto, 4, {configurable: true, value: 71});
            if (find(elements, 71, -1) !== 4 || find(elements, undefined, 0) !== -1)
                return 'primitive';
            const calls = [];
            const proxy = new Proxy(elements, {
                get(t, p) { calls.push('get' + p); return Reflect.get(t, p, t); },
                has(t, p) { calls.push('has' + p); return Reflect.has(t, p); }
            });
            if (find(proxy, b, 1) !== 1 || calls.join() !== 'getlength,has1,get1')
                return 'proxy ' + calls;
            delete elements.length;
            if (find(elements, last, -1) !== 3 || find(elements, b, 2) !== -1)
                return 'restored';
        }
        return 'ok';
    })()"#;
    let mut vm = detached_vm();
    assert_eq!(vm.eval(probe).unwrap(), "ok");
    let world = vm.create_isolated_world("live-index", false).unwrap();
    assert_eq!(vm.eval_in_isolated_context(world, probe).unwrap(), "ok");
}

#[test]
fn oilpan_live_index_of_resolves_adoption_after_conversion_and_after_close() {
    for isolated in [false, true] {
        let mut vm = new_storage_test_vm("https://live-list-index.test/");
        let world = isolated.then(|| vm.create_isolated_world("live-index", false).unwrap());
        let eval = |vm: &mut ScriptVm, source: &str| match world {
            Some(world) => vm.eval_in_isolated_context(world, source),
            None => vm.eval(source),
        };
        assert_eq!(
            eval(
                &mut vm,
                r#"(() => {
                const owner = document.createElement('section');
                owner.innerHTML = 't<i></i><b></b>';
                const elements = owner.children, nodes = owner.childNodes;
                const first = elements[0], last = elements[1];
                const find = (list, node, from) => Array.prototype.indexOf.call(list, node, from);
                const popup = open('about:blank');
                const other = popup.document;
                const start = {valueOf() {
                    other.adoptNode(owner);
                    owner.insertBefore(last, first);
                    return -2;
                }};
                if (find(elements, first, start) !== 1 || find(nodes, last, 0) !== 1 ||
                    find(elements, last, 0) !== 0) return 'move';
                Object.defineProperty(nodes, 'length', {configurable: true, get() {
                    document.adoptNode(owner);
                    owner.appendChild(last);
                    return 3;
                }});
                if (find(nodes, last, -1) !== 2 || find(elements, last, 0) !== 1)
                    return 'return';
                delete nodes.length;
                other.adoptNode(owner);
                globalThis.checkRetiredIndex = () =>
                    find(nodes, first, 1) === 1 && find(elements, last, -1) === 1;
                popup.close();
                return 'ok';
            })()"#
            )
            .unwrap(),
            "ok",
            "isolated={isolated}"
        );
        collect_at_boundary(&mut vm);
        assert_eq!(eval(&mut vm, "checkRetiredIndex()").unwrap(), "true");
    }
}

#[test]
fn oilpan_live_child_positions_follow_moves_and_interleaved_reads() {
    let mut vm = detached_vm();
    let probe = r#"(() => {
        const rows = Array.from({length: 6}, () => {
            const root = document.createElement('section');
            root.innerHTML = 't<i></i><!--gap--><b></b>'.repeat(16);
            const all = [];
            for (let child = root.firstChild; child; child = child.nextSibling) all.push(child);
            return {root, nodes: root.childNodes, children: root.children,
                    all, elements: all.filter(node => node.nodeType === 1)};
        });
        for (const indices of [[12, 13, 14, 15], [19, 18, 17, 16], [10, 26, 18, 27]]) {
            for (const index of indices) {
                for (const {nodes, children, all, elements} of rows) {
                    if (children[index] !== elements[index] || nodes.item(index) !== all[index] ||
                        children.item(index) !== elements[index] || nodes[index] !== all[index])
                        return 'interleaved';
                }
            }
        }
        const [a, b] = rows;
        const {root, nodes, children, all, elements} = a;
        if (children[11] !== elements[11] || children[12] !== elements[12] ||
            nodes[24] !== all[24] || nodes[23] !== all[23]) return 'mixed';
        const item = children.item({valueOf() {
            b.root.appendChild(elements[0]);
            return 13;
        }});
        if (item !== elements[14] || nodes[24] !== all[25] || b.children[32] !== elements[0])
            return 'moved during conversion';
        const gap = Array.from({length: 17}, () => document.createComment('gap'));
        elements[15].before(...gap);
        if (children[13] !== elements[14] || children[14] !== elements[15] ||
            children[13] !== elements[14]) return 'gap';
        root.replaceChildren(...elements.slice(1).reverse());
        if (nodes[13] !== elements[18] || children.item(14) !== elements[17])
            return 'reordered';
        root.replaceChildren();
        if (children[15] !== undefined || nodes.item(14) !== null ||
            13 in nodes || Object.getOwnPropertyDescriptor(children, '13'))
            return 'empty';
        return 'ok';
    })()"#;
    assert_eq!(vm.eval(probe).unwrap(), "ok");
    let world = vm.create_isolated_world("child-positions", false).unwrap();
    assert_eq!(vm.eval_in_isolated_context(world, probe).unwrap(), "ok");
}

#[test]
fn oilpan_live_child_positions_do_not_retain_removed_members_or_dropped_lists() {
    let mut vm = detached_vm();
    let baseline = live_nodes(&vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const owner = document.createElement('section');
                owner.innerHTML = '<span></span>'.repeat(24);
                const elements = owner.children;
                const nodes = owner.childNodes;
                const child = elements[13];
                if (child !== nodes.item(13)) return false;
                globalThis.positionRefs = [child, owner, elements, nodes].map(x => new WeakRef(x));
                child.remove();
                globalThis.heldList = elements;
                return true;
            })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const [removed, owner, list, nodes] = positionRefs;
                if (removed.deref() || owner.deref() !== heldList[12].parentNode ||
                    list.deref() !== heldList || nodes.deref()[13] !== heldList[13])
                    return false;
                heldList = null;
                return true;
            })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("positionRefs.every(ref => !ref.deref())").unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), baseline);
}

#[test]
fn detached_snapshot_item_ignores_inherited_indices_and_backing_array_properties() {
    let mut vm = detached_vm();
    let check = r#"
        (() => {
          const parsed = new DOMParser().parseFromString('<div></div>', 'text/html');
          const offline = document.implementation.createHTMLDocument('offline');
          for (const doc of [parsed, offline]) {
            const owner = doc.createElement('section');
            owner.innerHTML = '<i></i><i></i><i></i>';
            const list = owner.querySelectorAll('i');
            const item = NodeList.prototype.item;
            const first = list[0];
            let visibleReads = 0;
            Object.defineProperty(list, 'length', {value: 16});
            Object.setPrototypeOf(list, Object.create(Object.getPrototypeOf(list), {
              5: {get() { ++visibleReads; return first; }}
            }));
            if (list[5] !== first || visibleReads !== 1) return 'visible getter';
            if (item.call(list, 5) !== null || visibleReads !== 1) return 'item getter';
            if (item.call(list, 0) !== first) return 'first';
            let arrayReads = 0;
            Object.defineProperty(Array.prototype, 8191, {
              configurable: true, get() { ++arrayReads; return 17; }
            });
            try {
              if (list[8191] !== undefined || item.call(list, 8191) !== null || arrayReads !== 0)
                return 'array getter';
            } finally { delete Array.prototype[8191]; }
          }
          return 'ok';
        })()
    "#;
    assert_eq!(vm.eval(check).unwrap(), "ok");
    let world = vm.create_isolated_world("detached-item", false).unwrap();
    assert_eq!(vm.eval_in_isolated_context(world, check).unwrap(), "ok");
}

#[test]
fn oilpan_fresh_child_holders_never_copy_a_previous_object_or_its_native_owner() {
    for isolated in [false, true] {
        let mut vm = detached_vm();
        let world = isolated.then(|| vm.create_isolated_world("child-factory", false).unwrap());
        let eval = |vm: &mut ScriptVm, source: &str| match world {
            Some(world) => vm.eval_in_isolated_context(world, source),
            None => vm.eval(source),
        };
        let create = r#"
        (() => {
          const elementPrototype = HTMLCollection.prototype;
          const nodesPrototype = NodeList.prototype;
          const probes = [];
          function create(index) {
            const owner = document.createElement('div');
            owner.innerHTML = 't<i id="cell"></i><!--gap--><b></b>';
            const elements = owner.children, nodes = owner.childNodes;
            if (elements !== owner.children || nodes !== owner.childNodes ||
                Object.getPrototypeOf(elements) !== elementPrototype ||
                Object.getPrototypeOf(nodes) !== nodesPrototype ||
                Object.hasOwn(elements,'marker') || Object.hasOwn(nodes,'marker') ||
                Object.hasOwn(elements,'length') || Object.hasOwn(nodes,'length') ||
                elements.length !== 2 || nodes.length !== 4 ||
                elements.namedItem('cell') !== elements[0] ||
                nodes.item(1) !== elements[0] || elements.item(1) !== nodes[3] ||
                Object.getOwnPropertyDescriptor(elements,'1').value !== nodes[3] ||
                Array.prototype.indexOf.call(nodes,elements[1]) !== 3)
              throw Error('wrong private view ' + index);
            elements.marker = index;
            nodes.marker = index + 100;
            probes.push([owner,elements,nodes,elements[1]].map(x => new WeakRef(x)));
            return {owner,elements,nodes};
          }
          for(let i=0;i<6;++i) {
            const {owner,elements,nodes} = create(i);
            if (i < 2) {
              Object.setPrototypeOf(elements, Object.create(elementPrototype));
              Object.setPrototypeOf(nodes, Object.create(nodesPrototype));
              Object.defineProperty(elements, 'length', {value:0});
              Object.defineProperty(nodes, 'length', {value:0});
            }
            if(i===2)globalThis.keepChildList = nodes;
            if(i===3) {
              owner.replaceChildren();
              if (elements[0] !== undefined || nodes.item(0) !== null) return 'stale';
            }
          }
          globalThis.childListProbes = probes;
          return 'ok';
        })()
        "#;
        let release = r#"
        (() => {
          for (const [i,row] of childListProbes.entries()) {
            if (i===2) {
              const [owner, elements, nodes, last] = row.map(ref => ref.deref());
              if (!owner || owner.childNodes !== keepChildList || nodes !== keepChildList ||
                  owner.children !== elements || elements.marker !== 2 || nodes.marker !== 102 ||
                  last !== nodes[3] || last !== elements[1]) return 'lost';
              owner.appendChild(document.createElement('strong'));
              if (elements[2] !== nodes[4]) return 'change';
            } else if (row.some(ref => ref.deref())) return 'unexpected ' + i;
          }
          globalThis.keepChildList = null;
          return 'ok';
        })()
        "#;
        assert_eq!(eval(&mut vm, create).unwrap(), "ok");
        collect_at_boundary(&mut vm);
        collect_at_boundary(&mut vm);
        assert_eq!(eval(&mut vm, release).unwrap(), "ok", "isolated={isolated}");
        collect_at_boundary(&mut vm);
        collect_at_boundary(&mut vm);
        assert_eq!(
            eval(
                &mut vm,
                "childListProbes.every(row => row.every(ref => !ref.deref()))"
            )
            .unwrap(),
            "true",
            "isolated={isolated}"
        );
    }
}

#[test]
fn oilpan_query_snapshots_wrap_deferred_members_without_issuing_ids() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.queryRoot = document.createElement("div");
        queryRoot.innerHTML = "<article>" + "<span>x</span>".repeat(65) + "<b>y</b></article>";
        void 0"#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let initial = counts(&vm);
    assert!(initial.1 >= 66);
    assert_eq!(
        vm.eval(
            r#"(() => {
                globalThis.rows = queryRoot.querySelectorAll("span");
                globalThis.one = queryRoot.querySelectorAll("b");
                queryRoot = null;
                return rows.length === 65 && one.length === 1;
            })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), initial);

    // The two lists are now the only roots of the detached tree. Read a
    // full leaf, a second leaf, the final partial leaf and a singleton.
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const bulk = Array.from(rows);
                const viaIterator = [...rows];
                if (bulk.length !== 65 || viaIterator.length !== 65 ||
                    !bulk.every((node, i) => node === viaIterator[i] && rows.item(i) === node) ||
                    Array.prototype.indexOf.call(rows, bulk[32]) !== 32 ||
                    Object.getOwnPropertyDescriptor(rows, "64").value !== bulk[64] ||
                    rows.item(65) !== null || rows[65] !== undefined ||
                    one.item(0) !== one[0] || one[0] !== Array.from(one)[0]) return false;
                bulk[32].marker = 31;
                one[0].marker = 32;
                return true;
            })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), initial);
    collect_at_boundary(&mut vm);
    assert_eq!(counts(&vm), initial);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const target = rows[32];
                const result = rows.item({ valueOf() {
                    target.remove();
                    return 32;
                }});
                const other = document.implementation.createHTMLDocument("");
                other.body.appendChild(one[0]);
                return target === result && result.marker === 31 && result.parentNode === null &&
                    rows.length === 65 && rows[32] === target && one.item(0) === other.body.firstChild &&
                    one[0].marker === 32 && one[0].ownerDocument === other;
            })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_unread_query_snapshots_release_unissued_members() {
    let mut vm = detached_vm();
    collect_at_boundary(&mut vm);
    let baseline = live_nodes(&vm);
    vm.eval(
        r#"(() => {
            const root = document.createElement("div");
            root.innerHTML = "<article>" + "<span>x</span>".repeat(33) + "</article>";
            globalThis.rootRef = new WeakRef(root);
            globalThis.unread = root.querySelectorAll("span");
        })()"#,
    )
    .unwrap();
    let initial = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert!(initial.1 >= 66);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("!!rootRef.deref() && unread.length === 33")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        initial
    );
    vm.eval("unread = null").unwrap();
    collect_at_boundary(&mut vm);
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("rootRef.deref() === undefined").unwrap(), "true");
    assert_eq!(live_nodes(&vm), baseline);
    let final_counts = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert_eq!(final_counts, (initial.0, 0, initial.2));
}
