use super::*;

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
