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
    for size in [1, 2, 65] {
        let mut vm = detached_vm();
        vm.eval("void document.body").unwrap();
        let baseline = live_nodes(&vm);
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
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
            vm.eval(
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
            vm.eval("!listRef.deref() && !nodeRef.deref()").unwrap(),
            "true"
        );
        assert_eq!(live_nodes(&vm), baseline, "snapshot size {size}");
    }
}
