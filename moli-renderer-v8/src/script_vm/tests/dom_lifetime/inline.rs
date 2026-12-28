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
