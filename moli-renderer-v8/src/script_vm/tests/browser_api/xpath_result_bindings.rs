use super::*;

#[test]
fn xpath_result_members_validate_receivers_and_convert_indices_before_algorithms() {
    let mut vm = new_parsed_test_vm(
        "https://xpath-result-bindings.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/xpath-result-native-bindings.js"
        ))
        .expect("XPathResult binding matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "3240");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap()
    );
}

#[test]
fn borrowed_xpath_result_members_preserve_values_cursor_and_mutation_state() {
    let mut vm = new_parsed_test_vm(
        "https://xpath-result-borrowed.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(r#"
      globalThis.xpathProxyRecords = [];
      globalThis.xpathProxyTraps = 0;
      const other = document.querySelector('#child').contentWindow;
      for (const owner of [globalThis, other]) for (const flavor of ['live', 'html', 'xml']) {
        const doc = flavor === 'live' ? owner.document : flavor === 'html' ?
          owner.document.implementation.createHTMLDocument('xpath') : owner.document.implementation.createDocument(null, 'r');
        for (let type=1;type<=9;type++) {
          const root = doc.createElement('root');
          const a = root.appendChild(doc.createElement('a'));
          const b = root.appendChild(doc.createElement('b'));
          (doc.body || doc.documentElement).appendChild(root);
          xpathProxyRecords.push({owner, doc, type, root, a, b,
            callee: owner === globalThis ? other : globalThis,
            handler: {get() {xpathProxyTraps++; throw Error('get');},
              getPrototypeOf() {xpathProxyTraps++; throw Error('getPrototypeOf');}}});
        }
      }
      // Materialize the trees before taking any iterator mutation baseline.
      for (const record of xpathProxyRecords) {
        const {doc,root,type} = record;
        record.target = doc.evaluate(type===1?'7':type===2?"'value'":type===3?'true()':'child::*',root,null,type,null);
      }
      true;
    "#).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "xpathProxyRecords").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let records = v8::Local::<v8::Array>::try_from(value).unwrap();
        assert_eq!(records.length(), 54);
        for index in 0..records.length() {
            let value = records.get_index(scope, index).unwrap();
            let record = v8::Local::<v8::Object>::try_from(value).unwrap();
            let key = v8::String::new(scope, "target").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(value).unwrap();
            assert!(crate::web_api_interfaces::XPathResult::is_instance(
                scope, target
            ));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      for (const [index, record] of xpathProxyRecords.entries()) {
        const {callee,target,type,a,b} = record;
        const methods = callee.XPathResult.prototype;
        const get = (name,receiver) => Object.getOwnPropertyDescriptor(methods,name).get.call(receiver);
        const check = (value,name) => {if (!value) throw Error(`${index}/${type}: ${name}`);};
        const typeError = body => {try {body();return false;} catch(error) {return Object.getPrototypeOf(error) === callee.TypeError.prototype;}};
        for (const prototype of [record.owner.XPathResult.prototype, null]) {
          const receiver = Object.setPrototypeOf(target, prototype);
          check(get('resultType',receiver) === type && !get('invalidIteratorState',receiver), 'initial state');
          if (type===1) check(get('numberValue',receiver) === 7, 'number');
          if (type===2) check(get('stringValue',receiver) === 'value', 'string');
          if (type===3) check(get('booleanValue',receiver) === true, 'boolean');
          if (type===8 || type===9) check(get('singleNodeValue',receiver) === a, 'single node');
          if (type===6 || type===7) check(get('snapshotLength',receiver) === 2 && methods.snapshotItem.call(receiver,0) === a && methods.snapshotItem.call(receiver,1) === b, 'snapshot');
        }
        if (type===4 || type===5) check(methods.iterateNext.call(target) === a &&
          record.owner.XPathResult.prototype.iterateNext.call(target) === b && methods.iterateNext.call(target) === null &&
          record.owner.XPathResult.prototype.iterateNext.call(target) === null, 'shared iterator cursor');
        let converted = 0;const sentinel = {};
        try {methods.snapshotItem.call(target,{valueOf(){converted++;throw sentinel;}});throw Error('missing exception');}
        catch(error) {check(error === sentinel && converted === 1,'index conversion before result kind');}
        const author = new Proxy(target, record.handler);
        for (const member of ['resultType','invalidIteratorState','numberValue','stringValue','booleanValue','singleNodeValue','snapshotLength'])
          check(typeError(() => get(member,author)), 'author proxy ' + member);
        converted = 0;
        check(typeError(() => methods.snapshotItem.call(author,{valueOf(){converted++;return 0;}})) && converted === 0, 'author proxy before conversion');
        check(xpathProxyTraps === 0, 'no author traps');
      }
      // Mutations invalidate a whole Document. Test all cursors before mutating
      // any tree so another record's legitimate invalidation cannot mask a bug.
      for (const [index, record] of xpathProxyRecords.entries()) {
        const {callee,target,type,root,a,b} = record;
        if (type<4 || type>7) continue;
        root.setAttribute('mutation','changed');
        const methods = callee.XPathResult.prototype;
        const get = (name,receiver) => Object.getOwnPropertyDescriptor(methods,name).get.call(receiver);
        for (const prototype of [record.owner.XPathResult.prototype, null]) {
          const receiver = Object.setPrototypeOf(target, prototype);
          if (type===4 || type===5) {
            if (!get('invalidIteratorState',receiver)) throw Error(`${index}: missing invalidation`);
            let error;try {methods.iterateNext.call(receiver);} catch(caught) {error=caught;}
            if (error?.name !== 'InvalidStateError' || error.code !== 11 || Object.getPrototypeOf(error) !== callee.DOMException.prototype)
              throw Error(`${index}: invalid iterator error`);
          } else if (get('invalidIteratorState',receiver) || get('snapshotLength',receiver) !== 2 ||
            methods.snapshotItem.call(receiver,0) !== a || methods.snapshotItem.call(receiver,1) !== b)
            throw Error(`${index}: mutated snapshot changed`);
        }
      }
      for (const record of xpathProxyRecords) record.root.remove();
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn registered_xpath_results_keep_the_original_snapshot_and_cursor() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        document.body.innerHTML = '<p>a</p><p>b</p>';
        const evaluate = (source, type) => document.evaluate(source, document, null, type, null);
        const iter = evaluate('//p', XPathResult.ORDERED_NODE_ITERATOR_TYPE);
        const snap = evaluate('//p', XPathResult.ORDERED_NODE_SNAPSHOT_TYPE);
        const count = evaluate('count(//p)', XPathResult.NUMBER_TYPE);
        const single = evaluate('//p', XPathResult.FIRST_ORDERED_NODE_TYPE);
        globalThis.iterView = new Proxy(iter, {});
        globalThis.snapshotView = new Proxy(snap, {});
        globalThis.countView = new Proxy(count, {});
        globalThis.firstView = new Proxy(single, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(
        &mut vm,
        &["iterView", "snapshotView", "countView", "firstView"],
    );
    let result = vm.eval(r###"(() => {
        if (countView.numberValue !== 2 || firstView.singleNodeValue !== document.querySelector('p')) return 'typed';
        if (snapshotView.resultType !== 7 || snapshotView.snapshotLength !== 2 ||
            snapshotView.snapshotItem(1) !== snap.snapshotItem(1) || snapshotView.snapshotItem(2) !== null) return 'snapshot';
        if (iterView.iterateNext() !== snap.snapshotItem(0) || iter.iterateNext() !== snap.snapshotItem(1)) return 'cursor';
        document.body.appendChild(document.createElement('p'));
        if (!iterView.invalidIteratorState || snapshotView.snapshotLength !== 2) return 'mutation';
        try { iterView.iterateNext(); return 'stale'; } catch (e) { if (e.name !== 'InvalidStateError') throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
