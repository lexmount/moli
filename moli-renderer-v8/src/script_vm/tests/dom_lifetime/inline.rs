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

#[test]
fn oilpan_inline_reflectors_migrate_only_live_ids_on_page_teardown() {
    let mut vm = detached_vm();
    vm.eval("void document.body").unwrap();
    let start = vm._context_host.borrow().dom_host().dom().len();
    vm.eval(
        r#"globalThis.survivors = Array.from({length: 521}, (_, i) => {
            const node = document.createElement("span");
            node.marker = i;
            return node;
        }).filter((_, i) => i === 0 || i === 520); void 0"#,
    )
    .unwrap();
    let first = DomHandle::new(start);
    let dead = DomHandle::new(start + 256);
    let last = DomHandle::new(start + 520);
    {
        let owner = vm._context_host.borrow();
        assert_eq!(owner.dom_host().dom().len(), start + 521);
        for id in [first, last] {
            assert_eq!(owner.node_reflector_status_for_test(id), (false, true));
        }
    }
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host
            .borrow()
            .node_reflector_status_for_test(dead),
        (false, false)
    );
    assert_eq!(
        vm.eval("survivors[0].marker === 0 && survivors[1].marker === 520")
            .unwrap(),
        "true"
    );
    vm.close_page_context_resources_for_context_teardown();
    let owner = vm._context_host.borrow();
    assert!(!owner.dom_host().has_node_heap());
    for id in [first, last] {
        assert_eq!(owner.node_reflector_status_for_test(id), (true, true));
    }
    assert_eq!(owner.node_reflector_status_for_test(dead), (false, false));
}

#[test]
fn oilpan_numeric_registration_does_not_replace_an_inline_wrapper() {
    let mut vm = detached_vm();
    vm.eval("void document.body").unwrap();
    let start = vm._context_host.borrow().dom_host().dom().len();
    let id = DomHandle::new(start);
    vm.eval(
        r#"globalThis.row = document.body.appendChild(document.createElement('span'));
           row.marker = 'main'; void 0"#,
    )
    .unwrap();
    assert_eq!(
        vm._context_host.borrow().node_reflector_status_for_test(id),
        (false, true)
    );
    let world = vm.create_isolated_world("numeric-owner", false).unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"globalThis.other = document.body.lastChild;
               const isolated = other.marker === undefined;
               other.marker = 'isolated'; isolated"#,
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm._context_host.borrow().node_reflector_status_for_test(id),
        (true, true)
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            "document.body.lastChild === other && other.marker === 'isolated'"
        )
        .unwrap(),
        "true"
    );
    vm.destroy_isolated_world_context(world);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("document.body.lastChild === row && row.marker === 'main'")
            .unwrap(),
        "true"
    );
    vm.eval("row.remove(); row = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host.borrow().node_reflector_status_for_test(id),
        (false, false)
    );
}

#[test]
fn oilpan_borrowed_relatives_survive_split_reentry_and_retirement() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const holder = document.createElement("div");
            holder.innerHTML = "<section><b>first</b>gap<i>last</i></section>";
            globalThis.keptChild = holder.querySelector("b");
            holder.replaceChildren();
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    let section = {
        let host = vm._context_host.borrow();
        let snapshot = host.dom_host().dom().clone();
        let section = snapshot
            .nodes()
            .find(|node| node.is_html_element_named("section"))
            .unwrap()
            .id();
        assert_eq!(snapshot.parent_node(section), None);
        assert_eq!(host.node_reflector_status_for_test(section), (false, false));
        section
    };
    // The parent has never had a wrapper. Its first child is now the
    // only incoming light-tree edge to this detached top-level element.
    assert_eq!(
        vm.eval(
            r#"(() => {
        const section = keptChild.parentNode;
        const gap = keptChild.nextSibling;
        const last = gap.nextElementSibling;
        const first = keptChild.firstChild;
        section.mark = 7;
        first.mark = 13;
        last.mark = 17;
        return section.parentNode === null && section.firstElementChild === keptChild &&
            section.lastChild === last && last.previousSibling === gap &&
            last.previousElementSibling === keptChild &&
            gap.data === "gap" && first.data === "first" &&
            section.querySelectorAll("i")[0] === last;
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm._context_host
            .borrow()
            .node_reflector_status_for_test(section),
        (false, true)
    );
    assert_eq!(vm.eval(r#"(() => {
        const section = keptChild.parentElement;
        const last = section.lastElementChild;
        if (section.mark !== 7 || last.mark !== 17 || keptChild.firstChild.mark !== 13) return false;
        last.setAttribute("data-move", {toString() {
            document.body.appendChild(last);
            return "done";
        }});
        return last === document.body.lastChild && last.getAttribute("data-move") === "done" &&
            keptChild.nextElementSibling === null && last.mark === 17;
    })()"#).unwrap(), "true");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("keptChild.parentNode.mark === 7 && document.body.lastChild.mark === 17")
            .unwrap(),
        "true"
    );
    vm.close_page_context_resources_for_context_teardown();
    let host = vm._context_host.borrow();
    assert_eq!(host.node_reflector_status_for_test(section), (true, true));
}

#[test]
fn oilpan_primary_child_views_defer_descriptors_until_general_access() {
    let mut vm = detached_vm();
    vm.eval("void document.body").unwrap();
    let root = DomHandle::new(vm._context_host.borrow().dom_host().dom().len());
    assert_eq!(
        vm.eval(
            r#"(() => {
            const owner = document.createElement("div");
            owner.innerHTML = '<span id="first"></span><b></b>';
            globalThis.elementView = owner.children;
            globalThis.nodeView = owner.childNodes;
            return elementView[1] === nodeView[1] &&
                elementView[0] === owner.firstChild &&
                elementView === owner.children && nodeView === owner.childNodes;
        })()"#
        )
        .unwrap(),
        "true"
    );
    let counts = |vm: &ScriptVm| vm._context_host.borrow().child_view_counts_for_test(root);
    assert_eq!(counts(&vm), (2, 0));
    collect_at_boundary(&mut vm);
    assert_eq!(counts(&vm), (2, 0));
    assert_eq!(
        vm.eval("elementView.namedItem('first') === nodeView[0] && elementView.length === 2")
            .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), (2, 1));
    assert_eq!(
        vm.eval(
            r#"(() => {
            const owner = nodeView[0].parentNode;
            owner.prepend(document.createTextNode("prefix"));
            return nodeView.length === 3 && nodeView.item(1) === elementView[0] &&
                elementView.length === 2 && owner.childNodes === nodeView;
        })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), (2, 2));
}

#[test]
fn oilpan_child_factories_use_trusted_prototypes_and_keep_distinct_brands() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const makeViews = () => {
                const node = document.createElement('div');
                node.innerHTML = '<i></i><b></b>';
                return [node.children, node.childNodes];
            };
            const names = ['HTMLCollection', 'NodeList'];
            const constructors = names.map(key => window[key]);
            const globals = names.map(key => Object.getOwnPropertyDescriptor(window,key));
            const views = makeViews();
            for (const view of views) Object.setPrototypeOf(view, null);
            try {
                for (const name of names) Object.defineProperty(window, name, {
                    configurable: true, get() { throw new Error('global constructor lookup'); }
                });
                for (let i = 0; i < 12; ++i) {
                    const pair = makeViews();
                    for (const [index, view] of pair.entries()) {
                        const ctor = constructors[index];
                        if (Object.getPrototypeOf(view)!==ctor.prototype ||
                            !(view instanceof ctor) || view.constructor!==ctor ||
                            view[0]!==pair[0][0] || view.length!==2 ||
                            ctor.prototype.item.call(view,1)!==pair[1][1]) return false;
                        const spoof = Object.create(view);
                        let rejected = false;
                        try { ctor.prototype.item.call(spoof, 1); }
                        catch (e) { rejected = e instanceof TypeError; }
                        if (!rejected || spoof[0]!==view[0]) return false;
                    }
                }
                return views.every(view => Object.getPrototypeOf(view)===null);
            } finally {
                names.forEach((name,i)=>Object.defineProperty(window,name,globals[i]));
            }
        })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_cold_primary_child_reads_keep_direct_members_through_gc_and_reentry() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const root = document.createElement("div");
        root.innerHTML = "a<b>one</b>gap<i>two</i>" + "<u></u>".repeat(12);
        globalThis.elements = root.children;
        globalThis.nodes = root.childNodes;
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const second = elements[1], first = elements.item(0), text = nodes[2];
        second.mark = 11;
        first.mark = 19;
        text.mark = 23;
        return second === nodes[3] && first === nodes.item(1) &&
            text.data === "gap" && second.previousSibling === text &&
            elements.item(13) === nodes[15];
    })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
        const root = nodes[0].parentNode;
        const saved = elements[1];
        const added = document.createElement("em");
        const shifted = elements.item({valueOf() {
            root.prepend(added);
            return 2;
        }});
        return shifted === saved && shifted.mark === 11 &&
            elements[1].mark === 19 && nodes[3].mark === 23 &&
            elements[0] === added && elements[14] === nodes.item(16);
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn primary_node_copies_start_with_fresh_bindings_and_unmodified_prototypes() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
  const make = () => {
    const box = document.createElement("section");
    box.innerHTML = "<span>source</span><span>second</span>";
    return box;
  };
  const first = make(), original = first.firstChild;
  const marker = Symbol("first");
  original[marker] = 41;
  original.firstChild[marker] = 42;
  original.setAttribute("data-n", "a");
  let hits = 0;
  original.addEventListener("ping", () => ++hits);
  Object.setPrototypeOf(original, Object.create(HTMLSpanElement.prototype));
  Object.freeze(original);
  // A fresh native instance must not inherit instance state, a changed
  // prototype, an expando or the native binding of an earlier instance.
  for (let i = 0; i < 128; ++i) {
    const tree = make(), node = tree.firstElementChild;
    if (node === original || node === node.nextSibling || node !== tree.childNodes[0])
      return "identity";
    if (Object.getPrototypeOf(node) !== HTMLSpanElement.prototype ||
        !Object.isExtensible(node) || marker in node || marker in node.firstChild)
      return "state";
    if (node.ownerDocument !== document || node.parentNode !== tree ||
        node.firstChild.data !== "source" || node.firstChild.parentNode !== node ||
        node.hasAttribute("data-n")) return "native";
    node.dispatchEvent(new Event("ping"));
    if (i === 0) globalThis.keptTemplateTestNode = node;
  }
  original.dispatchEvent(new Event("ping"));
  if (original !== first.firstChild || hits !== 1 || original[marker] !== 41 ||
      original.firstChild[marker] !== 42) return "original";
  return "ok";
})()"#
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
  const iframe = document.createElement("iframe");
  document.body.appendChild(iframe);
  const child = iframe.contentWindow;
  const make = target => {
    const root = target.createElement("div");
    root.innerHTML = "<span>a</span><span>b</span>";
    return root.firstElementChild;
  };
  const a = make(document), b = make(child.document), c = make(document);
  if (Object.getPrototypeOf(a) !== HTMLSpanElement.prototype ||
      Object.getPrototypeOf(c) !== HTMLSpanElement.prototype ||
      Object.getPrototypeOf(b) !== child.HTMLSpanElement.prototype) return "realm";
  const get = Object.getOwnPropertyDescriptor(Node.prototype, "firstChild").get;
  if (get.call(b) !== b.firstChild || get.call(a).data !== "a") return "borrowed";
  b.remember = 7;
  iframe.remove();
  if (b.remember !== 7 || b.firstChild.data !== "a" || c.remember !== undefined) return "retired";
  return "ok";
})()"#
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(
        vm.eval("keptTemplateTestNode.parentNode.firstChild === keptTemplateTestNode")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_deferred_child_views_keep_their_owner_until_numbered_access() {
    let mut vm = detached_vm();
    let cache = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            Ok(crate::native_bridge::identity::retain_context_wrapper_cache_for_test(scope))
        })
        .unwrap();
    vm.eval(
        r#"(() => {
            const box = document.createElement("div");
            box.innerHTML = "<article><section><span>a</span><b>b</b></section></article>";
            globalThis.row = box.firstChild.firstChild;
        })()"#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let initial = counts(&vm);
    assert!(initial.1 >= 5);
    let wrappers = cache.inline_node_count();
    assert_eq!(
        vm.eval(
            r#"(() => {
                globalThis.ownerRef = new WeakRef(row);
                globalThis.elements = row.children;
                globalThis.nodes = row.childNodes;
                const second = elements[1];
                second.marker = 31;
                row = null;
                return nodes.item(1) === second && nodes[0] === elements[0] &&
                    elements[2] === undefined && nodes.item(2) === null;
            })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(cache.inline_node_count(), wrappers + 2);
    assert_eq!(counts(&vm), initial);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const owner = ownerRef.deref();
                return owner && owner.children === elements && owner.childNodes === nodes &&
                    elements[1] === nodes.item(1) && nodes[1].marker === 31;
            })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), initial);
    // The length getter resolves a general descriptor. Both previously
    // attached lists must retain their identity after normal registration.
    assert_eq!(
        vm.eval(
            r#"(() => {
                if (nodes.length !== 2) return false;
                const owner = ownerRef.deref(), second = elements[1];
                const result = nodes.item({ valueOf() {
                    owner.prepend("before");
                    return 2;
                }});
                return owner.children === elements && owner.childNodes === nodes &&
                    result === second && elements[1] === second && second.marker === 31 &&
                    nodes.length === 3 && elements.length === 2;
            })()"#
        )
        .unwrap(),
        "true"
    );
    assert!(counts(&vm).2 > initial.2);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("nodes[2] === elements[1] && nodes[2].marker === 31")
            .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_retirement_registers_both_deferred_child_views_before_export() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const root = document.createElement("div");
            root.innerHTML = "<article><span>x</span></article>";
            const owner = root.firstChild.firstChild;
            globalThis.elements = owner.children;
            globalThis.nodes = owner.childNodes;
        })()"#,
    )
    .unwrap();
    let initial = vm._context_host.borrow().oilpan_number_counts_for_test();
    assert!(initial.1 >= 2);
    collect_at_boundary(&mut vm);
    let before = vm
        ._context_host
        .borrow()
        .registered_live_collections_for_test()
        .1;
    assert_eq!(
        vm._context_host.borrow().oilpan_number_counts_for_test(),
        initial
    );
    vm.close_page_context_resources_for_context_teardown();
    let host = vm._context_host.borrow();
    assert!(!host.dom_host().has_node_heap());
    assert_eq!(host.registered_live_collections_for_test().1, before + 2);
}
