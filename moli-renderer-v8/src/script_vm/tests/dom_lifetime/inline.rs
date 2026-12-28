use super::*;

#[test]
fn oilpan_main_nodes_have_one_traced_wrapper_without_secondary_weak_handles() {
    let mut vm = detached_vm();
    vm.eval("void document.body").unwrap();
    let cache = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            Ok(crate::native_bridge::identity::retain_context_wrapper_cache_for_test(scope))
        })
        .unwrap();
    let baseline = cache.inline_node_count();
    let other = cache.wrapper_entry_count() - baseline;

    vm.eval(
        r#"globalThis.inlineRoots = Array.from({length: 521}, (_, i) => {
          const root = document.createElement('div');
          root.innerHTML = '<span>text</span>';
          root.firstChild.firstChild.marker = i;
          return root;
        }); void 0"#,
    )
    .unwrap();
    assert_eq!(cache.inline_node_count(), baseline + 3 * 521);
    assert_eq!(
        cache.wrapper_entry_count() - cache.inline_node_count(),
        other
    );
    vm.eval("inlineRoots = inlineRoots.filter((_, i) => i % 65 === 0); void 0")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(cache.inline_node_count(), baseline + 3 * 9);
    assert_eq!(
        vm.eval(
            r#"inlineRoots.every((root, i) => {
              const child = root.querySelector('span');
              const text = child.firstChild;
              return text.marker === i * 65 && root.firstChild === child &&
                     child.parentNode === root && text.parentElement === child &&
                     root.nodeType === 1 && text.nodeType === 3;
            })"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("inlineRoots = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(cache.inline_node_count(), baseline);
    drop(vm);
    assert_eq!(cache.inline_node_count(), 0);
    assert_eq!(cache.strong_wrapper_entry_count(), 0);
}

#[test]
fn oilpan_inline_wrappers_preserve_native_brands_and_borrowed_reads() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.el = document.createElement('div');
        el.innerHTML = '<span>text</span>';
        globalThis.getType = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
        globalThis.getFirst = Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild').get;
        globalThis.oldChild = el.firstChild;
        globalThis.fake = Object.create(Node.prototype);
    "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(r#"(() => {
          const attr = document.createAttribute('id');
          for (const other of [fake, new Proxy(el, {}), el.children, el.classList, document.createRange()]) {
            for (const getter of [getType, getFirst]) {
              try { getter.call(other); return false; }
              catch (e) { if (!(e instanceof TypeError)) return false; }
            }
          }
          return getType.call(attr) === 2 && getFirst.call(attr) === null &&
            getType.call(el) === 1 && getFirst.call(el) === oldChild &&
            getType.call(oldChild.firstChild) === 3 &&
            el.querySelectorAll('span')[0] === oldChild;
        })()"#).unwrap(),
        "true"
    );
}

#[test]
fn oilpan_primary_child_indices_switch_between_links_and_versioned_results() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const root = document.createElement('div');
            root.innerHTML = 'a<!--gap-->'.repeat(8) + '<i></i>'.repeat(32);
            const elements = root.children, nodes = root.childNodes;
            const first = root.firstElementChild, last = root.lastChild;
            first.order = 1;
            last.order = 32;
            if (elements[0] !== first || elements.item(31) !== last ||
                nodes.item(16) !== first || nodes[47] !== last ||
                elements[32] !== undefined || nodes.item(48) !== null) return false;
            const added = document.createElement('b');
            const hit = elements.item({valueOf() {
                root.prepend(added);
                return 0;
            }});
            if (hit !== added || elements[1] !== first || nodes[17] !== first ||
                nodes[48] !== last || elements[32] !== last) return false;
            root.replaceChildren(last, first);
            globalThis.retainedList = elements;
            return nodes[0] === last && elements.item(1) === first &&
                elements.item(32) === null && nodes[48] === undefined;
        })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
            const list = retainedList;
            const root = list[0].parentNode;
            if (list !== root.children || list[0].order !== 32 || list[1].order !== 1)
                return false;
            root.replaceChildren();
            return list.length === 0 && list[0] === undefined && list.item(1) === null;
        })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_child_indices_use_the_holder_and_fall_through_for_absent_members() {
    let mut vm = detached_vm();
    let probe = r#"(() => {
            for (const name of ['children', 'childNodes']) {
                const root = document.createElement('div');
                root.innerHTML = '<i id="first"></i><b></b>';
                const list = root[name], first = root.firstChild;
                const inherited = Object.create(list), proxy = new Proxy(list, {});
                if (inherited[0] !== first || proxy[0] !== first ||
                    Reflect.get(list, '0', root) !== first) return 'holder' + name;
                const data = Object.getOwnPropertyDescriptor(list, '0');
                if (!data.enumerable || data.writable || data.value !== first ||
                    Reflect.defineProperty(list, '0', {value: 7}) ||
                    Reflect.deleteProperty(list, '0') || Reflect.set(list, '0', 9))
                    return 'descriptor' + name;
                if (name === 'children' && list.first !== first) return 'named';
                if (Object.keys(list).join() !== '0,1' ||
                    Object.keys(list).join() !== '0,1') return 'keys' + name;
                let hits = 0;
                Object.setPrototypeOf(list, Object.create(Object.getPrototypeOf(list), {
                    2: {get() {
                        hits++;
                        root.appendChild(document.createElement('u'));
                        return this;
                    }}
                }));
                if (list.item(2) !== null || list[2] !== list || hits !== 1 ||
                    list[2] !== root.lastChild || hits !== 1 ||
                    Object.keys(list).join() !== '0,1,2') return 'reentry' + name;
            }
            return true;
        })()"#;
    assert_eq!(vm.eval(probe).unwrap(), "true");
    let world = vm
        .create_isolated_world("isolated-child-holders", false)
        .unwrap();
    assert_eq!(vm.eval_in_isolated_context(world, probe).unwrap(), "true");
}

#[test]
fn oilpan_retained_frame_keeps_both_child_views_and_their_realm() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const frame = document.createElement('iframe');
            document.body.appendChild(frame);
            const doc = frame.contentDocument;
            doc.body.innerHTML = '<div><i></i><b></b></div>';
            const root = doc.body.firstChild;
            const first = root.firstChild, last = root.lastChild;
            const children = root.children, nodes = root.childNodes;
            const childProto = frame.contentWindow.HTMLCollection.prototype;
            globalThis.checkViewFrame = () =>
                root.children === children && root.childNodes === nodes &&
                Object.getPrototypeOf(children) === childProto &&
                children[0] === first && nodes[1] === last &&
                HTMLCollection.prototype.item.call(children, 1) === last &&
                NodeList.prototype.item.call(nodes, 0) === first;
            if (!checkViewFrame()) return false;
            frame.remove();
            return checkViewFrame();
        })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval("checkViewFrame()").unwrap(), "true");
}
