use super::*;

#[test]
fn parent_node_members_validate_their_owning_interface_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://parent-node-bindings.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!(
            "../../../../tests/fixtures/parent-node-owner-bindings.js"
        ))
        .expect("ParentNode owner matrix should complete");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "2142");
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .unwrap(),
    );
}

#[test]
fn parent_node_members_accept_element_fragment_and_shadow_receivers_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://parent-node-native-proxies.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(
        r#"
        globalThis.parentNodeRecords = [];
        globalThis.parentNodeTraps = 0;
        const nonNodeOwner = document.createElement('div');
        nonNodeOwner.valueOf = () => {parentNodeTraps++; throw new Error('non-Node conversion');};
        globalThis.nonNodeParentTarget = nonNodeOwner.attributes;
        const other = document.querySelector('#child').contentWindow;
        for (const owner of [globalThis, other]) {
          for (const flavor of ['live', 'html', 'adopted']) {
            for (const kind of ['Element', 'DocumentFragment', 'ShadowRoot']) {
              let doc = flavor === 'live' ? owner.document : flavor === 'html' ?
                owner.document.implementation.createHTMLDocument('parent') :
                new owner.DOMParser().parseFromString('<!doctype html><title>parent</title>', 'text/html');
              const target = kind === 'Element' ? doc.createElement('div') : kind === 'DocumentFragment' ?
                doc.createDocumentFragment() : doc.createElement('div').attachShadow({mode: 'open'});
              const a = target.appendChild(doc.createElement('a')); a.id = 'inside';
              const b = target.appendChild(doc.createElement('b'));
              if (flavor === 'adopted') {
                owner.document.adoptNode(kind === 'ShadowRoot' ? target.host : target);
                doc = owner.document;
              }
              const handler = {
                get() {parentNodeTraps++; throw new Error('get trap');},
                getPrototypeOf() {parentNodeTraps++; throw new Error('prototype trap');}
              };
              parentNodeRecords.push({kind, doc, target, a, b, handler, owner,
                callee: owner === globalThis ? other : globalThis});
            }
          }
        }
        true;
        "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "parentNodeRecords").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let records = v8::Local::<v8::Array>::try_from(value).unwrap();
        assert_eq!(records.length(), 18);
        for index in 0..records.length() {
            let value = records.get_index(scope, index).unwrap();
            let record = v8::Local::<v8::Object>::try_from(value).unwrap();
            let key = v8::String::new(scope, "target").unwrap();
            let value = record.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(value).unwrap();
            assert_eq!(
                crate::web_api_interfaces::Element::is_instance(scope, target),
                index % 3 == 0,
            );
            assert_eq!(
                crate::web_api_interfaces::DocumentFragment::is_instance(scope, target),
                index % 3 != 0,
            );
            assert_eq!(
                crate::web_api_interfaces::ShadowRoot::is_instance(scope, target),
                index % 3 == 2,
            );
        }
        let key = v8::String::new(scope, "nonNodeParentTarget").unwrap();
        let value = global.get(scope, key.into()).unwrap();
        let target = v8::Local::<v8::Object>::try_from(value).unwrap();
        assert!(crate::web_api_interfaces::NamedNodeMap::is_instance(
            scope, target,
        ));
        assert!(crate::native_bridge::node_runtime_and_handle_from_object(scope, target).is_err(),);
        assert!(
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, target,)
                .is_err(),
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              for (const [index, record] of parentNodeRecords.entries()) {
                const {kind, target, doc, a, b, owner, callee} = record;
                const check = (passed, name) => {
                  if (!passed) throw new Error(`${index}/${kind}: ${name}`);
                };
                const prototype = callee[kind === 'Element' ? 'Element' : 'DocumentFragment'].prototype;
                const get = name => Object.getOwnPropertyDescriptor(prototype, name).get.call(target);
                const fails = body => {
                  try { body(); return false; }
                  catch (error) { return Object.getPrototypeOf(error) === callee.TypeError.prototype; }
                };
                const children = get('children'), list = prototype.querySelectorAll.call(target, '*');
                check(children.length === 2 && get('firstElementChild') === a && get('lastElementChild') === b && get('childElementCount') === 2, 'initial children');
                check(prototype.querySelector.call(target, '#inside') === a, 'querySelector identity');
                check(list.length === 2 && list[0] === a, 'querySelectorAll contents');
                check(Object.getPrototypeOf(list) === owner.NodeList.prototype, 'querySelectorAll realm');
                if (kind !== 'Element') check(prototype.getElementById.call(target, 'inside') === a, 'getElementById identity');
                const first = doc.createElement('first'), last = doc.createElement('last');
                prototype.prepend.call(target, first); prototype.append.call(target, last);
                check(get('firstElementChild') === first && get('lastElementChild') === last && children.length === 4 && list.length === 2, 'prepend and append');
                prototype.moveBefore.call(target, last, first);
                check(get('firstElementChild') === last && get('lastElementChild') === b && children.length === 4, 'moveBefore');
                const next = doc.createElement('next');
                prototype.replaceChildren.call(target, next, 'tail');
                check(children.length === 1 && get('firstElementChild') === next && get('lastElementChild') === next, 'replaceChildren');
                let conversions = 0;
                const poison = {toString() {conversions++; throw 1;}};
                const author = new Proxy(target, record.handler);
                for (const name of ['children', 'firstElementChild', 'lastElementChild', 'childElementCount']) {
                  check(fails(() => Object.getOwnPropertyDescriptor(prototype, name).get.call(author)), `author proxy ${name}`);
                }
                for (const name of ['prepend', 'append', 'replaceChildren', 'querySelector', 'querySelectorAll']) {
                  check(fails(() => prototype[name].call(author, poison)), `author proxy ${name}`);
                }
                check(fails(() => prototype.moveBefore.call(author, next, null)), 'author proxy moveBefore');
                if (kind !== 'Element') check(fails(() => prototype.getElementById.call(author, poison)), 'author proxy getElementById');
                check(conversions === 0 && parentNodeTraps === 0, 'no conversions or traps');
              }
              return true;
            })()"#,
        )
        .unwrap(),
        "true",
    );
}
