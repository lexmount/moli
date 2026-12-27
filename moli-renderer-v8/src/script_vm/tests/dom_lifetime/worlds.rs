use super::*;

#[test]
fn oilpan_isolated_listeners_follow_their_target_and_retire_with_the_realm() {
    let mut vm = detached_vm();
    let world = vm.create_isolated_world("listener-owner", false).unwrap();
    vm.eval_in_isolated_context(
        world,
        r#"(() => {
            function listen(target) {
                target.addEventListener('probe', () => {
                    target.setAttribute('data-seen', 'isolated');
                });
                return new WeakRef(target);
            }
            globalThis.gone = listen(document.createElement('li'));
            globalThis.live = listen(document.body.appendChild(document.createElement('li')));
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "!gone.deref() && live.deref() === document.body.lastChild"
        )
        .unwrap(),
        "true"
    );
    vm.eval(
        "globalThis.row = document.body.lastChild; globalThis.count = 0; \
         row.addEventListener('probe', () => count++); row.dispatchEvent(new Event('probe'))",
    )
    .unwrap();
    assert_eq!(
        vm.eval("row.getAttribute('data-seen')").unwrap(),
        "isolated"
    );
    vm.destroy_isolated_world_context(world);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            "row.removeAttribute('data-seen'); row.dispatchEvent(new Event('probe')); \
             count === 2 && !row.hasAttribute('data-seen')",
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .native_bridge()
            .isolated_world_wrapper_cache_state_for_test(),
        None
    );
}

#[test]
fn oilpan_active_isolated_world_releases_discarded_nodes_and_views() {
    let mut vm = detached_vm();
    let world = vm.create_isolated_world("detached-views", false).unwrap();
    let before = live_nodes(&vm);
    vm.eval_in_isolated_context(
        world,
        r#"(() => {
            const row = document.createElement('li');
            row.innerHTML = '<output>42</output>';
            const child = row.firstChild;
            child.back = row;
            globalThis.refs = [row, child, row.dataset, row.style, row.classList, row.children]
                .map(object => new WeakRef(object));
            globalThis.view = child.classList;
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"(() => {
                const [row, child, data, style, classes, list] = refs.map(ref => ref.deref());
                return child.back === row && child.classList === view && row.dataset === data &&
                    row.style === style && row.classList === classes &&
                    row.children === list && list[0] === child;
            })()"#,
        )
        .unwrap(),
        "true"
    );
    vm.eval_in_isolated_context(world, "view = null").unwrap();
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm.eval_in_isolated_context(world, "refs.every(ref => !ref.deref())")
            .unwrap(),
        "true"
    );
    assert_eq!(live_nodes(&vm), before);
}

#[test]
fn oilpan_retiring_a_world_drops_only_its_own_backlinks() {
    let mut vm = detached_vm();
    let first = vm.create_isolated_world("first-owner", false).unwrap();
    let second = vm.create_isolated_world("second-owner", false).unwrap();
    vm.eval(
        "globalThis.row = document.body.appendChild(document.createElement('li')); \
         row.marker = 'main'; globalThis.mainList = row.children; 'ok'",
    )
    .unwrap();
    for (world, name) in [(first, "first"), (second, "second")] {
        vm.eval_in_isolated_context(
            world,
            &format!(
                r#"(() => {{
                    const row = document.body.lastChild;
                    row.marker = '{name}';
                    row.children.marker = '{name}-list';
                    globalThis.ref = new WeakRef(row);
                    globalThis.classes = new WeakRef(row.classList);
                }})()"#
            ),
        )
        .unwrap();
    }
    vm.eval("row.remove()").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(first, "ref.deref().marker")
            .unwrap(),
        "first"
    );
    vm.destroy_isolated_world_context(first);
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
    }
    assert_eq!(
        vm._context_host
            .borrow()
            .native_bridge()
            .isolated_world_wrapper_cache_state_for_test()
            .unwrap()
            .0,
        1
    );
    assert_eq!(
        vm.eval_in_isolated_context(
            second,
            "ref.deref().marker === 'second' && ref.deref().children.marker === 'second-list' && \
             classes.deref() === ref.deref().classList",
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("row.marker === 'main' && row.children === mainList")
            .unwrap(),
        "true"
    );
    vm.eval("row = mainList = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(second, "!ref.deref() && !classes.deref()")
            .unwrap(),
        "true"
    );
}
