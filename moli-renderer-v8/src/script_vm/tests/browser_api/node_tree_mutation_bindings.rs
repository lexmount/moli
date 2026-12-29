use super::*;

#[test]
fn attribute_and_adjacent_methods_check_receivers_and_arguments_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://element-extended-bindings.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/attribute-node-arguments.js"
        ))
        .expect("Element argument matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "2208");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap()
    );
}

#[test]
fn failed_child_node_conversion_does_not_adopt_earlier_arguments() {
    let mut vm = new_parsed_test_vm(
        "https://child-node-throwing-tail.test/base.html",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const foreign = document.querySelector('iframe').contentDocument;
  const parent = document.createElement('div');
  const target = parent.appendChild(document.createElement('i'));
  const moved = foreign.body.appendChild(foreign.createElement('b'));
  const marker = {};
  const observer = new MutationObserver(() => {});
  observer.observe(parent, {childList: true});
  observer.observe(foreign.body, {childList: true});
  for (const method of ['before', 'after', 'replaceWith']) {
    try {
      target[method](moved, {toString() { throw marker; }});
      return 'accepted ' + method;
    } catch (error) {
      if (error !== marker) return 'exception';
    }
    if (moved.ownerDocument !== foreign || moved.parentNode !== foreign.body ||
        target.parentNode !== parent || parent.childNodes.length !== 1 ||
        observer.takeRecords().length) return method;
  }
  return 'ok';
})()
"#,
        )
        .expect("keep earlier node arguments attached when a later conversion throws");
    assert_eq!(result, "ok");
}

#[test]
fn child_node_empty_variadic_operations_only_remove_for_replace_with() {
    let mut vm = new_parsed_test_vm(
        "https://child-node-empty-variadic-operations.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('');
  for (const node of [doc.createTextNode('x'), doc.createComment('x'), doc.createElement('i')]) {
    const root = doc.createElement('div');
    root.append('left', node, 'right');
    const observer = new MutationObserver(() => {});
    observer.observe(root, {childList: true});
    node.before();
    node.after();
    if (observer.takeRecords().length !== 0) return 'insertion';
    node.replaceWith();
    const [record, extra] = observer.takeRecords();
    if (!record || extra || record.removedNodes.length !== 1 || record.removedNodes[0] !== node ||
        record.addedNodes.length || record.previousSibling !== root.firstChild ||
        record.nextSibling !== root.lastChild || node.parentNode) return node.nodeName;
  }
  return 'ok';
})()
"#,
        )
        .expect("compare zero-argument ChildNode mutation records");
    assert_eq!(result, "ok");
}

#[test]
fn html_and_child_replacement_preserve_ranges_and_custom_element_reaction_order() {
    let mut vm = new_parsed_test_vm(
        "https://bulk-child-removal-boundaries.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/bulk-child-removal-boundaries.js"
        ))
        .expect("bulk child removal boundary matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "16");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn node_string_setters_preserve_utf16_and_report_the_first_child_once() {
    let mut vm = new_parsed_test_vm("https://node-write.test/", "<!doctype html><body>");
    let result = vm.eval(r#"
        (() => {
            const parent = document.createElement('p');
            const observer = new MutationObserver(() => {});
            observer.observe(parent, {childList: true, characterData: true, subtree: true});
            parent.nodeValue = 'ignored';
            parent.textContent = 'A😀\uD800';
            const child = parent.firstChild;
            const records = observer.takeRecords();
            if (records.length !== 1 || records[0].type !== 'childList' ||
                records[0].addedNodes.length !== 1 || records[0].addedNodes[0] !== child ||
                records[0].removedNodes.length !== 0 || records[0].previousSibling ||
                records[0].nextSibling || child.nodeValue !== 'A😀\uD800') return false;
            const range = document.createRange();
            range.setStart(child, 3);
            range.setEnd(child, 4);
            child.nodeValue = 'x\uDC00';
            if (range.startOffset || range.endOffset || parent.textContent !== 'x\uDC00') return false;
            child.textContent = null;
            return child.nodeValue === '' && parent.firstChild === child &&
                observer.takeRecords().map(r => r.type).join() === 'characterData,characterData';
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn text_content_replacement_keeps_prior_independent_observer_records() {
    let mut vm = new_parsed_test_vm(
        "https://bulk-child-removal-record-history.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/bulk-child-removal-record-history.js"
        ))
        .expect("bulk child removal record history matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "8");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn replace_children_records_fragment_removal_before_destination_replacement() {
    let mut vm = new_parsed_test_vm(
        "https://fragment-replace-record-order.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.createElement('div');
  const source = document.createDocumentFragment();
  const first = source.appendChild(document.createElement('b'));
  const last = source.appendChild(document.createElement('i'));
  const old = parent.appendChild(document.createComment('old'));
  const observer = new MutationObserver(() => {});
  for (const target of [source, parent]) observer.observe(target, { childList: true });
  parent.replaceChildren(source);
  const records = observer.takeRecords();
  parent.replaceChildren();
  const [remove, replace] = records;
  return [
    records.length, remove.target === source, remove.removedNodes.length,
    remove.removedNodes[0] === first, remove.removedNodes[1] === last,
    replace.target === parent, replace.addedNodes[0] === first,
    replace.addedNodes[1] === last, replace.removedNodes[0] === old,
  ].join('|');
})()
"#,
        )
        .expect("order fragment and destination records during replaceChildren");
    assert_eq!(result, "2|true|2|true|true|true|true|true|true");
}

#[test]
fn node_tree_mutations_validate_arguments_before_hierarchy_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://node-tree-mutation-bindings.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/node-tree-mutation-bindings.js"
        ))
        .expect("Node tree mutation matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "16045");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed).slice(0, 30))")
            .unwrap(),
    );
}

#[test]
fn rejected_node_tree_mutations_preserve_source_document_and_parent() {
    let mut vm = new_parsed_test_vm(
        "https://node-tree-mutation-atomicity.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/node-tree-validation-atomicity.js"
        ))
        .expect("Rejected Node tree mutation matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "320");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed).slice(0, 30))")
            .unwrap(),
    );
}

#[test]
fn node_tree_mutations_preserve_author_properties_and_deep_native_identity() {
    let mut vm = new_parsed_test_vm(
        "https://node-tree-mutation-properties.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/node-tree-author-properties.js"
        ))
        .expect("Node mutation property preservation matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "41");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn node_tree_mutations_preserve_registered_native_proxy_arguments_and_receiver_owners() {
    let mut vm = new_parsed_test_vm(
        "https://node-tree-native-proxies.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(r#"
      globalThis.nodeTreeProxyRecords = [];
      globalThis.nodeTreeProxyTraps = 0;
      const other = document.querySelector('#child').contentWindow;
      for (const owner of [globalThis, other]) {
        const callee = owner === globalThis ? other : globalThis;
        for (const flavor of ['live', 'html', 'xml', 'parsed', 'new']) {
          const doc = flavor === 'live' ? owner.document : flavor === 'html' ?
            owner.document.implementation.createHTMLDocument('mutations') : flavor === 'xml' ?
            owner.document.implementation.createDocument(null, 'root') : flavor === 'new' ?
            new owner.Document() : new owner.DOMParser().parseFromString('<root/>', 'application/xml');
          for (const kind of ['Element', 'DocumentFragment', 'ShadowRoot', 'Attr', 'Text']) {
            const parent = kind === 'Element' ? doc.createElement('parent') :
              kind === 'DocumentFragment' ? doc.createDocumentFragment() : kind === 'ShadowRoot' ?
              doc.createElementNS('http://www.w3.org/1999/xhtml', 'div').attachShadow({mode: 'open'}) :
              kind === 'Attr' ? doc.createAttribute('attr') : doc.createTextNode('parent');
            const a = doc.createComment('a'), b = doc.createTextNode('\ud800b\udfff'), c = doc.createComment('c');
            const aliases = [parent, a, b, c].map(target => {
              const handler = Object.create(null);
              handler.get = () => {nodeTreeProxyTraps++; throw Error('native get');};
              handler.getPrototypeOf = () => {nodeTreeProxyTraps++; throw Error('native prototype');};
              return {target, handler};
            });
            nodeTreeProxyRecords.push({kind, doc, parent, a, b, c, aliases, callee, expectedData: b.data,
              calleePrototype: callee.Object.prototype});
          }
        }
      }
      true;
    "#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "nodeTreeProxyRecords").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let records = v8::Local::<v8::Array>::try_from(value).unwrap();
        assert_eq!(records.length(), 50);
        for index in 0..records.length() {
            let value = records.get_index(scope, index).unwrap();
            let record = v8::Local::<v8::Object>::try_from(value).unwrap();
            let key = v8::String::new(scope, "calleePrototype").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let prototype = v8::Local::<v8::Object>::try_from(value).unwrap();
            let context = prototype.get_creation_context(scope).unwrap();
            let key = v8::String::new(scope, "aliases").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let aliases = v8::Local::<v8::Array>::try_from(value).unwrap();
            assert_eq!(aliases.length(), 4);
            for index in 0..aliases.length() {
                let value = aliases.get_index(scope, index).unwrap();
                let alias = v8::Local::<v8::Object>::try_from(value).unwrap();
                let key = v8::String::new(scope, "target").unwrap();
                let value = alias.get(scope, key.into()).unwrap();
                let target = v8::Local::<v8::Object>::try_from(value).unwrap();
                let target = moli_webapi_declare::web_api_object_target(scope, target).unwrap();
                let key = v8::String::new(scope, "handler").unwrap();
                let value = alias.get(scope, key.into()).unwrap();
                let handler = v8::Local::<v8::Object>::try_from(value).unwrap();
                let proxy = {
                    // The alias realm intentionally differs from its native
                    // target's owner. Receiver data must come from the target.
                    let scope = &mut v8::ContextScope::new(scope, context);
                    let proxy = v8::Proxy::new(scope, target, handler).unwrap();
                    moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
                    proxy
                };
                assert!(crate::web_api_interfaces::Node::is_instance(
                    scope,
                    proxy.into()
                ));
                let key = v8::String::new(scope, "proxy").unwrap();
                assert!(alias.set(scope, key.into(), proxy.into()).unwrap());
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      for (const [index, record] of nodeTreeProxyRecords.entries()) {
        const {kind, doc, parent, a, b, c, aliases, callee, expectedData} = record;
        const [receiver, aa, bb, cc] = aliases.map(alias => alias.proxy);
        const methods = callee.Node.prototype;
        const check = (passed, name) => {if (!passed) throw Error(`${index}/${kind}: ${name}`);};
        const typeError = body => {
          try {body(); return false;}
          catch (error) {return Object.getPrototypeOf(error) === callee.TypeError.prototype;}
        };
        const domError = (name, body) => {
          try {body(); return false;}
          catch (error) {return error.name === name && Object.getPrototypeOf(error) === callee.DOMException.prototype;}
        };
        for (const method of ['appendChild', 'insertBefore', 'replaceChild', 'removeChild']) {
          const args = ['insertBefore', 'replaceChild'].includes(method) ? [aa, bb] : [aa];
          check(typeError(() => methods[method].apply(new Proxy(receiver, {}), args)), `author receiver ${method}`);
          args[0] = new Proxy(aa, {});
          check(typeError(() => methods[method].apply(receiver, args)), `author argument ${method}`);
        }
        for (const method of ['insertBefore', 'replaceChild']) {
          check(typeError(() => methods[method].call(receiver, aa, {})), `second argument ${method}`);
        }
        check(a.parentNode === null && b.parentNode === null && c.parentNode === null, 'invalid arguments are atomic');
        if (kind === 'Attr' || kind === 'Text') {
          check(domError('HierarchyRequestError', () => methods.appendChild.call(receiver, aa)), 'append hierarchy');
          check(domError('HierarchyRequestError', () => methods.insertBefore.call(receiver, aa, null)), 'insert hierarchy');
          check(domError('HierarchyRequestError', () => methods.replaceChild.call(receiver, aa, bb)), 'replace hierarchy');
          check(domError('NotFoundError', () => methods.removeChild.call(receiver, aa)), 'remove membership');
        } else {
          check(methods.appendChild.call(receiver, aa) === aa && parent.firstChild === a, 'append alias identity');
          check(methods.insertBefore.call(receiver, bb, aa) === bb && parent.firstChild === b, 'insert alias identity');
          check(methods.replaceChild.call(receiver, cc, aa) === aa && parent.lastChild === c, 'replace alias identity');
          check(methods.removeChild.call(receiver, bb) === bb && parent.firstChild === c, 'remove alias identity');
          check(a.parentNode === null && b.parentNode === null && c.parentNode === parent, 'native parent links');
          check([a, b, c].every(node => node.ownerDocument === doc) && b.data === expectedData, 'native owner and character data');
        }
        check(nodeTreeProxyTraps === 0, 'no author traps');
      }
      return true;
    })()"#).unwrap(), "true");
}
