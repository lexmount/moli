use super::*;

fn native_alias_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    template: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let handler = crate::util::new_null_prototype_object(scope);
    for name in ["get", "getPrototypeOf"] {
        let key = crate::util::v8str(scope, name);
        let value = template.get(scope, key.into()).unwrap();
        assert_eq!(
            handler.create_data_property(scope, key.into(), value),
            Some(true)
        );
    }
    handler
}

fn native_node_alias_test_vm(setup: &str) -> StandaloneScriptVmHarness {
    native_node_alias_test_vm_with(setup, |_| {})
}

fn native_node_alias_test_vm_with(
    setup: &str,
    prepare: impl FnOnce(&mut StandaloneScriptVmHarness),
) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm("https://node-native-aliases.test/", "<!doctype html>");
    vm.eval(
        r#"
        globalThis.aliasTraps = 0;
        globalThis.aliasHandlerTemplate = {
          get() { aliasTraps++; throw Error('get trap'); },
          getPrototypeOf() { aliasTraps++; throw Error('prototype trap'); }
        };
        globalThis.assertAlias = (condition, message) => {
          if (!condition) throw Error(message);
        };
    "#,
    )
    .unwrap();
    prepare(&mut vm);
    vm.eval(&format!("(() => {{\n{setup}\n}})()")).unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "nodeAliasTargets");
        let targets = global.get(scope, key.into()).unwrap();
        let targets = v8::Local::<v8::Array>::try_from(targets).unwrap();
        let key = crate::util::v8str(scope, "aliasHandlerTemplate");
        let template = global.get(scope, key.into()).unwrap();
        let template = v8::Local::<v8::Object>::try_from(template).unwrap();
        let aliases = v8::Array::new(scope, targets.length() as i32);
        for index in 0..targets.length() {
            let target = targets.get_index(scope, index).unwrap();
            let target = v8::Local::<v8::Object>::try_from(target).unwrap();
            let backing = moli_webapi_declare::web_api_object_target(scope, target).unwrap();
            let handler = native_alias_handler(scope, template);
            let proxy = v8::Proxy::new(scope, backing, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            assert_eq!(aliases.set_index(scope, index, proxy.into()), Some(true));
            if index == 0 {
                let handler = native_alias_handler(scope, template);
                let revoked = v8::Proxy::new(scope, backing, handler).unwrap();
                moli_webapi_declare::register_web_api_proxy(scope, revoked).unwrap();
                revoked.revoke();
                let key = crate::util::v8str(scope, "revokedNodeAlias");
                assert_eq!(
                    global.create_data_property(scope, key.into(), revoked.into()),
                    Some(true)
                );
            }
        }
        let key = crate::util::v8str(scope, "nodeAliases");
        assert_eq!(
            global.create_data_property(scope, key.into(), aliases.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    vm
}

fn assert_node_private_state_is_backing_only(vm: &mut StandaloneScriptVmHarness) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for name in ["nodeAliasTargets", "nodeAliases"] {
            let objects = global
                .get(scope, crate::util::v8str(scope, name).into())
                .unwrap();
            let objects = v8::Local::<v8::Array>::try_from(objects).unwrap();
            for index in 0..objects.length() {
                let object = objects.get_index(scope, index).unwrap();
                let object = v8::Local::<v8::Object>::try_from(object).unwrap();
                let backing = moli_webapi_declare::web_api_object_target(scope, object).unwrap();
                assert!(!backing.is_proxy());
                if object.is_proxy() {
                    for slot in [
                        crate::native_bridge::document::DETACHED_STATE_SLOT,
                        crate::native_bridge::document::DETACHED_NATIVE_HANDLE_SLOT,
                        crate::native_bridge::document::DETACHED_LIVE_DELEGATE_SLOT,
                        "__moliDetachedElementBridgePrototype",
                        "__moliNamedNodeMapCache",
                        "__moliAttrObjectCache",
                        "__moliAriaElementReference:aria-controls",
                        "__moliAriaElementReferenceArrayCache:aria-controls",
                        "__moliDetachedDOMImplementation",
                        "__moliDocumentAssociatedWindow",
                    ] {
                        assert!(
                            crate::util::get_private_value(scope, object, slot).is_none(),
                            "{name}[{index}] must not own {slot}"
                        );
                    }
                }
            }
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn event_core_attributes_and_dispatch_flags_share_registered_native_state() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new Event('start', {bubbles: true, cancelable: true})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const write = (type, key, value, receiver = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).set.call(receiver, value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const proto = Event.prototype;
  assertAlias(read(Event, 'type') === 'start' && read(Event, 'bubbles'), 'initial');
  assertAlias(read(Event, 'timeStamp') === target.timeStamp, 'time');
  proto.preventDefault.call(alias);
  assertAlias(target.defaultPrevented && !read(Event, 'returnValue'), 'cancel');
  proto.stopPropagation.call(alias);
  assertAlias(target.cancelBubble && read(Event, 'cancelBubble'), 'stop');
  proto.initEvent.call(alias, 'next', false, true);
  assertAlias(target.type === 'next' && !target.bubbles && !target.defaultPrevented, 'reset');
  write(Event, 'returnValue', false);
  assertAlias(target.defaultPrevented, 'legacy cancellation');
  reject(() => proto.stopPropagation.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn registered_attr_arguments_share_their_native_state_when_attached_and_removed() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const attr = document.createAttribute('data-test');
        attr.value = 'before';
        globalThis.nodeAliasTargets = [attr];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const el = document.createElement('div');
  assertAlias(el.setAttributeNode(alias) === null, 'attach');
  assertAlias(el.getAttributeNode('data-test') === target, 'canonical attribute');
  assertAlias(read(Attr, 'ownerElement') === el, 'owner');
  assertAlias(el.setAttributeNodeNS(alias) === alias, 'same owner');
  el.setAttribute('data-test', 'after');
  assertAlias(target.value === 'after', 'backing');
  assertAlias(el.removeAttributeNode(alias) === alias && !target.ownerElement, 'detach');
  reject(() => el.setAttributeNode(new Proxy(target, {})));
  reject(() => el.setAttributeNode(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_node_factories_keep_private_state_only_on_backing_objects() {
    // The factory and browsing-context projection still produce canonical
    // Proxies. DOMParser now binds its native wrappers on first observation.
    // Exercise both representations with the same custom and select elements.
    const MARKUP: &str =
        "<!doctype html><body><x-native></x-native><select><option>one</option></select>";
    let mut vm = native_node_alias_test_vm_with(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const parsed = new DOMParser().parseFromString(projectedMarkup, 'text/html');
        assertAlias(parsed.body.firstChild === parsed.querySelector('x-native'), 'parsed identity');
        assertAlias(parsed.body.lastChild[0] === parsed.querySelector('option'), 'parsed selection');
        globalThis.nodeAliasTargets = [
          detached.createElement('select'), projected.body.firstChild, projected.body.lastChild,
          parsed.body.firstChild, parsed.body.lastChild,
          detached.createTextNode('text'), detached.createDocumentFragment()
        ];
    "#,
        |vm| {
            vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
                let projected =
                    crate::dom_parser::parse_browsing_context_document_projection_from_source(
                        scope,
                        url::Url::parse("https://node-native-aliases.test/projected").unwrap(),
                        MARKUP,
                        Some("text/html"),
                        None,
                        crate::parser::HtmlParser::with_scripting_enabled(false),
                    )
                    .unwrap();
                let global = scope.get_current_context().global(scope);
                let markup = v8::String::new(scope, MARKUP).unwrap();
                for (key, value) in [
                    ("projected", v8::Local::<v8::Value>::from(projected)),
                    ("projectedMarkup", markup.into()),
                ] {
                    let key = crate::util::v8str(scope, key);
                    assert_eq!(
                        global.create_data_property(scope, key.into(), value),
                        Some(true)
                    );
                }
                Ok(())
            })
            .unwrap();
        },
    );
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let values = global
            .get(scope, crate::util::v8str(scope, "nodeAliasTargets").into())
            .unwrap();
        let values = v8::Local::<v8::Array>::try_from(values).unwrap();
        assert_eq!(values.length(), 7);
        for index in 0..5 {
            let object =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index).unwrap()).unwrap();
            assert_eq!(object.is_proxy(), index < 3, "factory {index} wrapper kind");
            let backing = moli_webapi_declare::web_api_object_target(scope, object).unwrap();
            assert!(
                crate::util::get_private_object(
                    scope,
                    backing,
                    crate::native_bridge::document::DETACHED_STATE_SLOT
                )
                .is_some()
            );
            assert!(
                crate::util::get_private_value(
                    scope,
                    backing,
                    crate::native_bridge::document::DETACHED_NATIVE_HANDLE_SLOT
                )
                .is_some()
            );
            let canonical = crate::util::get_private_object(
                scope,
                backing,
                crate::dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT,
            )
            .unwrap();
            assert_eq!(
                canonical, object,
                "backing retains canonical JS identity for factory {index}"
            );
        }
        Ok(())
    })
    .unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
    vm.eval(r#"
        const n = Node.prototype;
        const text = Object.getOwnPropertyDescriptor(n, 'textContent');
        for (let i = 0; i < nodeAliases.length; i++) {
          const original = nodeAliasTargets[i], alias = nodeAliases[i];
          assertAlias(n.getRootNode.call(alias) === n.getRootNode.call(original), 'factory root ' + i);
          assertAlias(n.isEqualNode.call(n.cloneNode.call(alias, true), n.cloneNode.call(original, true)), 'factory clone ' + i);
          text.set.call(alias, 'updated');
          assertAlias(original.textContent === 'updated', 'factory state ' + i);
        }
        assertAlias(aliasTraps === 0, 'factory state lookup ran traps');
    "#).unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
}

#[test]
fn pointer_event_sequence_accessors_copy_registered_target_samples() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const point = new PointerEvent('pointermove', {pointerId: 8, clientX: 11});
        const event = new PointerEvent('pointermove', {coalescedEvents: [point], predictedEvents: [point]});
        globalThis.nodeAliasTargets = [event, point];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const key of ['getPredictedEvents', 'getCoalescedEvents']) {
    const get = PointerEvent.prototype[key];
    const first = get.call(alias);
    assertAlias(first.length === 1 && first[0] === nodeAliasTargets[1], key);
    first.pop();
    const second = get.call(alias);
    assertAlias(second.length === 1 && second[0] === target[key]()[0], 'snapshot ' + key);
    reject(() => get.call(new MouseEvent('move')));
    reject(() => get.call(revokedNodeAlias));
  }
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn registered_memory_info_accessors_read_the_original_heap_sample() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [performance.memory];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const type = {prototype: Object.getPrototypeOf(target)};
  for (const key of ['jsHeapSizeLimit','totalJSHeapSize','usedJSHeapSize']) {
    assertAlias(typeof target[key] === 'number' && read(type, key) === target[key], key);
  }
  reject(() => read(type, 'usedJSHeapSize', new Proxy(target, {})));
  reject(() => read(type, 'jsHeapSizeLimit', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_alias_arguments_preserve_native_identity() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodeAliasTargets = [
          detached.createElement('span'), detached.createElement('i'), detached.body
        ];
        nodeAliasTargets[0].textContent = 'child';
    "#,
    );
    vm.eval(
        r#"
        const [child, sibling, parent] = nodeAliasTargets;
        const [alias, siblingAlias, parentAlias] = nodeAliases;
        const n = Node.prototype;
        assertAlias(n.isSameNode.call(child, alias), 'same detached handle');
        assertAlias(n.isEqualNode.call(child, alias), 'equal detached node');
        assertAlias(n.appendChild.call(parentAlias, alias) === alias, 'append return identity');
        assertAlias(parent.firstChild === child, 'append reuses canonical node');
        assertAlias(n.contains.call(parentAlias, alias), 'contains alias');
        assertAlias(n.contains.call(parentAlias, child), 'contains canonical node');
        assertAlias(n.insertBefore.call(parentAlias, siblingAlias, alias) === siblingAlias,
                    'insert return identity');
        assertAlias(parent.firstChild === sibling && parent.lastChild === child &&
                    parent.childNodes.length === 2, 'insert reuses existing handles');
        assertAlias(n.removeChild.call(parentAlias, alias) === alias, 'remove return identity');
        assertAlias(child.parentNode === null && parent.childNodes.length === 1, 'remove alias');
        assertAlias(n.appendChild.call(document.body, alias) === alias, 'live append return identity');
        assertAlias(document.body.firstChild === child && child.ownerDocument === document,
                    'live append must adopt the existing handle');
        assertAlias(n.insertBefore.call(document.body, siblingAlias, alias) === siblingAlias,
                    'live insert return identity');
        assertAlias(document.body.firstChild === sibling && document.body.lastChild === child &&
                    document.body.childNodes.length === 2 && parent.childNodes.length === 0,
                    'live insert must move existing nodes');
        assertAlias(aliasTraps === 0, 'argument resolution ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn media_session_aliases_update_the_original_window_owned_session() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [navigator.mediaSession];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const write = (type, key, value, receiver = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).set.call(receiver, value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const proto = MediaSession.prototype;
  assertAlias(read(MediaSession, 'playbackState') === 'none', 'initial');
  write(MediaSession, 'playbackState', 'playing');
  assertAlias(target.playbackState === 'playing', 'write');
  target.playbackState = 'paused';
  assertAlias(read(MediaSession, 'playbackState') === 'paused', 'read');
  proto.setActionHandler.call(alias, 'play', () => {});
  proto.setActionHandler.call(alias, 'play', null);
  proto.setPositionState.call(alias, {duration: 12, position: 1});
  reject(() => proto.setPositionState.call(alias, {duration: 1, position: 5}));
  reject(() => proto.setPositionState.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn ice_candidate_aliases_preserve_parsed_fields_and_signal_only_original_values() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new RTCIceCandidate({
          candidate: 'candidate:abc 1 udp 123 192.0.2.1 5555 typ host',
          sdpMid: 'video', usernameFragment: 'fragment'
        })];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const key of ['candidate', 'sdpMid', 'sdpMLineIndex', 'foundation', 'component',
                    'priority', 'address', 'protocol', 'port', 'type', 'tcpType',
                    'relatedAddress', 'relatedPort', 'usernameFragment', 'relayProtocol', 'url']) {
    assertAlias(read(RTCIceCandidate, key) === target[key], key);
  }
  assertAlias(read(RTCIceCandidate, 'foundation') === 'abc', 'parsed');
  assertAlias(read(RTCIceCandidate, 'port') === 5555, 'port');
  const json = RTCIceCandidate.prototype.toJSON.call(alias);
  assertAlias(Object.keys(json).sort().join() === 'candidate,sdpMLineIndex,sdpMid,usernameFragment', 'fields');
  assertAlias(json.sdpMLineIndex === null && json.sdpMid === 'video', 'signal');
  assertAlias(json.usernameFragment === 'fragment' && json.candidate === target.candidate, 'raw');
  reject(() => read(RTCIceCandidate, 'candidate', new Proxy(target, {})));
  reject(() => RTCIceCandidate.prototype.toJSON.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_alias_setters_update_backing() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const element = detached.createElement('div');
        element.appendChild(detached.createElement('span'));
        globalThis.nodeAliasTargets = [detached.createTextNode('old'), element];
    "#,
    );
    vm.eval(
        r#"
        const [text, element] = nodeAliasTargets;
        const nodeValue = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeValue');
        const textContent = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
        nodeValue.set.call(nodeAliases[0], 'node value');
        assertAlias(text.data === 'node value', 'nodeValue did not update backing');
        assertAlias(nodeValue.get.call(nodeAliases[0]) === 'node value', 'nodeValue readback');
        textContent.set.call(nodeAliases[0], 'text content');
        assertAlias(text.data === 'text content', 'textContent did not update CharacterData');
        textContent.set.call(nodeAliases[1], 'replacement');
        assertAlias(element.textContent === 'replacement' && element.childNodes.length === 1 &&
                    element.firstChild.nodeType === 3, 'textContent did not replace children');
        textContent.set.call(nodeAliases[1], null);
        assertAlias(element.childNodes.length === 0, 'textContent did not clear children');
        assertAlias(aliasTraps === 0, 'setter ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn declared_event_payloads_retain_object_identity_and_subclass_checks() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const data = {value: 7};
        globalThis.nodeAliasTargets = [
          new MessageEvent('message', {data, origin: 'https://source.test', lastEventId: '42'}),
          new ErrorEvent('error', {message: 'failed', lineno: 9, error: data}),
          new StorageEvent('storage', {key: 'key', oldValue: 'previous'}),
          new PopStateEvent('popstate', {state: data}),
          new KeyboardEvent('keydown', {key: 'A', code: 'KeyA'}),
        ];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(MessageEvent, 'data') === target.data, 'data');
  assertAlias(read(MessageEvent, 'lastEventId') === '42', 'id');
  assertAlias(read(ErrorEvent, 'error', nodeAliases[1]) === target.data, 'error');
  assertAlias(read(ErrorEvent, 'lineno', nodeAliases[1]) === 9, 'line');
  assertAlias(read(StorageEvent, 'oldValue', nodeAliases[2]) === 'previous', 'old value');
  assertAlias(read(PopStateEvent, 'state', nodeAliases[3]) === target.data, 'state');
  assertAlias(read(KeyboardEvent, 'code', nodeAliases[4]) === 'KeyA', 'key');
  reject(() => read(InputEvent, 'data', alias));
  reject(() => read(MessageEvent, 'origin', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn clipboard_item_aliases_retain_presentation_and_type_list_identity() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new ClipboardItem({'text/plain':'sample'}, {presentationStyle:'inline'})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(ClipboardItem, 'types') === target.types, 'same list');
  assertAlias(target.types[0] === 'text/plain', 'format');
  assertAlias(read(ClipboardItem, 'presentationStyle') === 'inline', 'style');
  reject(() => read(ClipboardItem, 'types', new Proxy(target, {})));
  reject(() => read(ClipboardItem, 'presentationStyle', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn legacy_ui_initializers_preserve_detail_coordinates_and_composition_payloads() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new UIEvent('a'), new MouseEvent('b'),
          new CompositionEvent('c'), new KeyboardEvent('d')];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  UIEvent.prototype.initUIEvent.call(alias, 'view', true, false, window, 7);
  assertAlias(target.type === 'view' && target.detail === 7 && target.view === window, 'ui');
  MouseEvent.prototype.initMouseEvent.call(nodeAliases[1], 'click', true, true, window, 1, 0, 0, 12, 9);
  assertAlias(nodeAliasTargets[1].clientX === 12 && nodeAliasTargets[1].clientY === 9, 'mouse');
  CompositionEvent.prototype.initCompositionEvent.call(nodeAliases[2], 'compositionend', false, false, window, 'abc');
  assertAlias(nodeAliasTargets[2].data === 'abc', 'composition');
  KeyboardEvent.prototype.initKeyboardEvent.call(nodeAliases[3], 'keydown', true, true, window, 'x', 0);
  assertAlias(nodeAliasTargets[3].type === 'keydown' && nodeAliasTargets[3].bubbles, 'keyboard');
  reject(() => UIEvent.prototype.initUIEvent.call(revokedNodeAlias, 'rejected'));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_alias_clone_and_root_preserve_detached_semantics() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const html = document.implementation.createHTMLDocument('alias clone');
        const xml = new DOMParser().parseFromString('<root><child>xml</child></root>', 'text/xml');
        const element = html.createElement('span');
        element.textContent = 'html';
        html.body.appendChild(element);
        const fragment = html.createDocumentFragment();
        fragment.appendChild(html.createTextNode('fragment'));
        globalThis.nodeAliasTargets = [html, xml, element, html.createTextNode('orphan'), fragment];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        for (let i = 0; i < nodeAliases.length; i++) {
          const original = nodeAliasTargets[i];
          const alias = nodeAliases[i];
          assertAlias(n.getRootNode.call(alias) === n.getRootNode.call(original), 'root identity ' + i);
          assertAlias(n.getRootNode.call(alias, {composed: true}) === n.getRootNode.call(original),
                      'composed root identity ' + i);
          for (const deep of [false, true]) {
            const canonicalClone = n.cloneNode.call(original, deep);
            const aliasClone = n.cloneNode.call(alias, deep);
            assertAlias(aliasClone !== original && aliasClone !== alias, 'fresh clone ' + i);
            assertAlias(n.isEqualNode.call(canonicalClone, aliasClone), 'clone contents ' + i);
            assertAlias(Object.getPrototypeOf(canonicalClone) === Object.getPrototypeOf(aliasClone),
                        'clone prototype ' + i);
            if (original.nodeType === 9) {
              assertAlias(aliasClone.contentType === original.contentType, 'clone content type ' + i);
              assertAlias(aliasClone.characterSet === original.characterSet, 'clone character set ' + i);
              assertAlias(aliasClone.ownerDocument === null, 'document clone owner ' + i);
            } else {
              assertAlias(aliasClone.ownerDocument === original.ownerDocument, 'clone owner ' + i);
            }
          }
        }
        assertAlias(aliasTraps === 0, 'clone or getRootNode ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn clipboard_event_aliases_preserve_transfer_and_change_payload_identity() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const store = new DataTransfer();
        store.setData('text/plain', 'note');
        globalThis.nodeAliasTargets = [
          new ClipboardEvent('copy', {clipboardData: store}),
          new ClipboardChangeEvent('clipboardchange', {types: ['text/plain'], changeId: 42n})
        ];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const data = read(ClipboardEvent, 'clipboardData');
  assertAlias(data === target.clipboardData && data.getData('text/plain') === 'note', 'transfer');
  const change = nodeAliases[1];
  const types = read(ClipboardChangeEvent, 'types', change);
  assertAlias(types === nodeAliasTargets[1].types && Object.isFrozen(types), 'types');
  assertAlias(read(ClipboardChangeEvent, 'changeId', change) === 42n, 'change');
  reject(() => read(ClipboardChangeEvent, 'types', alias));
  reject(() => read(ClipboardEvent, 'clipboardData', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn motion_vector_aliases_keep_their_components_and_distinct_interface_brands() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const motion = new DeviceMotionEvent('devicemotion', {
          acceleration: {x:3, y:-2}, rotationRate: {alpha:7, gamma:1}
        });
        globalThis.nodeAliasTargets = [motion.acceleration, motion.rotationRate, motion];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(DeviceMotionEvent,'acceleration',nodeAliases[2]) === target, 'event payload');
  const a = Object.getPrototypeOf(target).constructor;
  const r = Object.getPrototypeOf(nodeAliasTargets[1]).constructor;
  assertAlias(read(a,'x') === 3 && read(a,'y') === -2 && read(a,'z') === null, 'acceleration');
  assertAlias(read(r,'alpha',nodeAliases[1]) === 7 && read(r,'gamma',nodeAliases[1]) === 1, 'rotation');
  reject(() => read(a, 'x', nodeAliases[1]));
  reject(() => read(r, 'alpha'));
  reject(() => read(a, 'x', new Proxy(target, {})));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_aliases_follow_adoption_through_dom_methods() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodeAliasTargets = [detached.createElement('select'), detached.createElement('div')];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        const textContent = Object.getOwnPropertyDescriptor(n, 'textContent');
        for (let i = 0; i < nodeAliases.length; i++) {
          const original = nodeAliasTargets[i];
          const alias = nodeAliases[i];
          assertAlias(n.isSameNode.call(alias, original), 'identity before adoption');
          const argument = i === 0 ? original : alias;
          assertAlias(document.adoptNode(argument) === argument, 'adopt return identity');
          assertAlias(n.appendChild.call(document.body, alias) === alias, 'append adopted alias');
          assertAlias(document.body.lastChild === original, 'adoption keeps canonical wrapper');
          assertAlias(n.isSameNode.call(alias, original), 'identity after adoption');
          assertAlias(n.contains.call(document.body, alias), 'live contains adopted alias');
          assertAlias(n.getRootNode.call(alias) === document, 'live root after adoption');
          textContent.set.call(alias, 'adopted');
          assertAlias(original.textContent === 'adopted' && original.ownerDocument === document &&
                      original.isConnected, 'live mutation through old alias');
        }
        assertAlias(document.body.childNodes.length === 2, 'adoption duplicated a node');
        assertAlias(aliasTraps === 0, 'adoption ran a trap');
    "#,
    )
    .unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
}

#[test]
fn notification_display_fields_and_data_share_the_native_record() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new Notification('Calendar', {
          body: 'Meeting', data: {n: 2}, lang: 'zh', silent: true, requireInteraction: true
        })];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const key of ['title', 'body', 'lang', 'silent', 'timestamp', 'data', 'requireInteraction', 'actions', 'vibrate']) {
    assertAlias(read(Notification, key) === target[key], key);
  }
  assertAlias(read(Notification, 'data').n === 2 && read(Notification, 'body') === 'Meeting', 'payload');
  reject(() => read(Notification, 'body', {}));
  reject(() => read(Notification, 'title', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn devicechange_handler_aliases_use_the_native_media_devices_listener_list() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [navigator.mediaDevices];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const key = 'ondevicechange';
  const set = Object.getOwnPropertyDescriptor(MediaDevices.prototype, key).set;
  const seen = [];
  target.ondevicechange = () => seen.push('original');
  assertAlias(read(MediaDevices, key) === target.ondevicechange, 'shared');
  set.call(alias, () => seen.push('replacement'));
  target.dispatchEvent(new Event('devicechange'));
  set.call(alias, null);
  target.dispatchEvent(new Event('devicechange'));
  assertAlias(target.ondevicechange === null && seen.join() === 'replacement', 'delivery');
  reject(() => read(MediaDevices, key, new Proxy(target, {})));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn lazy_performance_subobjects_preserve_cached_identity_through_native_aliases() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [performance];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const key of ['timing', 'navigation', 'eventCounts']) {
    const first = read(Performance, key);
    assertAlias(first === target[key] && first === read(Performance, key, alias), key);
    assertAlias(typeof first === 'object' && first !== null, 'value ' + key);
  }
  reject(() => read(Performance, 'timing', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_node_alias_caches_preserve_canonical_attribute_identity() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const select = detached.createElement('select');
        select.setAttribute('data-owner', 'before');
        globalThis.nodeAliasTargets = [select, detached];
    "#,
    );
    vm.eval(r#"
        const [element, doc] = nodeAliasTargets;
        const [alias, documentAlias] = nodeAliases;
        const attributes = Object.getOwnPropertyDescriptor(Element.prototype, 'attributes');
        assertAlias(attributes.get.call(alias) === element.attributes, 'shared NamedNodeMap');
        const attr = Element.prototype.getAttributeNode.call(alias, 'data-owner');
        assertAlias(attr === element.getAttributeNode('data-owner'), 'shared Attr cache');
        assertAlias(attr.ownerElement === element, 'canonical Attr owner');
        Element.prototype.setAttribute.call(alias, 'data-owner', 'after');
        assertAlias(attr.value === 'after', 'cached Attr follows native mutation');
        const added = doc.createAttribute('data-added');
        Element.prototype.setAttributeNode.call(alias, added);
        assertAlias(added.ownerElement === element, 'setAttributeNode canonical owner');
        assertAlias(Element.prototype.setAttributeNode.call(element, added) === added, 'same Attr through canonical receiver');
        assertAlias(Element.prototype.removeAttributeNode.call(alias, added) === added && added.ownerElement === null,
                    'remove Attr through alias');
        const controls = Object.getOwnPropertyDescriptor(Element.prototype, 'ariaControlsElements');
        const references = [element];
        controls.set.call(alias, references);
        assertAlias(controls.get.call(element) === controls.get.call(alias) && controls.get.call(element)[0] === element,
                    'shared ARIA references');
        controls.set.call(element, null);
        assertAlias(controls.get.call(alias) === null, 'ARIA references clear through canonical node');
        const implementation = Object.getOwnPropertyDescriptor(Document.prototype, 'implementation');
        assertAlias(implementation.get.call(documentAlias) === doc.implementation, 'shared DOMImplementation');
        assertAlias(aliasTraps === 0, 'cache lookup ran traps');
    "#).unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
}

#[test]
fn user_timing_detail_retains_entry_identity_through_native_wrappers() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [
          new PerformanceMark('start', {detail: {label: 'first'}}),
          performance.measure('end', {start: 0, detail: {label: 'second'}})
        ];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(PerformanceMark, 'detail') === target.detail && target.detail.label === 'first', 'mark');
  const measure = read(PerformanceMeasure, 'detail', nodeAliases[1]);
  assertAlias(measure === nodeAliasTargets[1].detail && measure.label === 'second', 'measure');
  reject(() => read(PerformanceMeasure, 'detail', alias));
  reject(() => read(PerformanceMark, 'detail', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_bar_aliases_resolve_visibility_through_their_window_owner() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [locationbar, menubar, personalbar, scrollbars, statusbar, toolbar];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const [i,bar] of nodeAliasTargets.entries()) {
    assertAlias(read(BarProp, 'visible', nodeAliases[i]) === bar.visible, 'owner '+i);
  }
  assertAlias(read(BarProp, 'visible') === target.visible, 'location');
  reject(() => read(BarProp, 'visible', new Proxy(target, {})));
  reject(() => read(BarProp, 'visible', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_node_alias_observers_report_canonical_targets() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodeAliasTargets = [detached.createElement('select')];
    "#,
    );
    vm.eval(
        r#"
        const element = nodeAliasTargets[0], alias = nodeAliases[0];
        const observer = new MutationObserver(() => {});
        observer.observe(alias, {attributes: true, childList: true});
        Element.prototype.setAttribute.call(alias, 'data-observed', 'yes');
        const option = element.ownerDocument.createElement('option');
        Node.prototype.appendChild.call(alias, option);
        const records = observer.takeRecords();
        assertAlias(records.length === 2 && records.every(record => record.target === element),
                    'observer reports canonical target');
        assertAlias(records[1].addedNodes[0] === option, 'observer reports canonical added node');
        observer.disconnect();
        assertAlias(aliasTraps === 0, 'observe ran traps');
    "#,
    )
    .unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
}

#[test]
fn select_options_mutations_follow_the_registered_collection_target() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const select = document.createElement('select');
        select.innerHTML = '<option>A</option><option>B</option>';
        globalThis.nodeAliasTargets = [select.options, select];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const write = (type, key, value, receiver = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).set.call(receiver, value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const Type = HTMLOptionsCollection;
  const select = nodeAliasTargets[1];
  write(Type, 'selectedIndex', 1);
  assertAlias(read(Type, 'selectedIndex') === 1 && select.value === 'B', 'select B');
  Type.prototype.remove.call(alias, 0);
  assertAlias(select.selectedIndex === 0 && target.length === 1, 'remove A');
  const c = document.createElement('option');
  Type.prototype.add.call(alias, c);
  assertAlias(select.options[1] === c, 'add C');
  write(Type, 'length', 1);
  assertAlias(!c.parentNode && target.length === 1, 'truncate');
  let calls = 0;
  reject(() => write(Type, 'selectedIndex', {valueOf(){ calls++; return 0; }}, revokedNodeAlias));
  assertAlias(calls === 0, 'unexpected conversion');
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn registered_image_data_wrappers_expose_the_same_mutable_pixel_view() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new ImageData(3, 2)];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  for (const key of ['width', 'height', 'colorSpace', 'data']) {
    assertAlias(read(ImageData, key) === target[key], key);
  }
  read(ImageData, 'data')[5] = 321;
  assertAlias(target.data[5] === 255, 'clamped backing');
  reject(() => read(ImageData, 'data', new Proxy(target, {})));
  reject(() => read(ImageData, 'width', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typed_om_scalar_setters_and_serialization_use_the_same_target() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new CSSUnitValue(2, 'px'), new CSSKeywordValue('auto')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const write = (type, key, value, receiver = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).set.call(receiver, value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const serialize = CSSStyleValue.prototype.toString;
  assertAlias(read(CSSUnitValue, 'unit') === 'px', 'unit');
  write(CSSUnitValue, 'value', 3.5);
  assertAlias(target.value === 3.5 && serialize.call(alias) === '3.5px', 'number');
  reject(() => write(CSSUnitValue, 'value', Infinity));
  assertAlias(read(CSSUnitValue, 'value') === 3.5, 'preserve number');
  const key = nodeAliases[1];
  write(CSSKeywordValue, 'value', 'none', key);
  assertAlias(nodeAliasTargets[1].value === 'none' && serialize.call(key) === 'none', 'keyword');
  reject(() => write(CSSKeywordValue, 'value', '', key));
  assertAlias(read(CSSKeywordValue, 'value', key) === 'none', 'preserve keyword');
  reject(() => read(CSSKeywordValue, 'value', alias));
  reject(() => serialize.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_node_alias_results_use_the_canonical_receivers_realm() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const frame = document.createElement('iframe');
        document.body.appendChild(frame);
        const foreign = frame.contentDocument;
        const element = foreign.createElement('div');
        element.appendChild(foreign.createElement('span'));
        foreign.body.appendChild(element);
        globalThis.nodeAliasTargets = [element, foreign.body, foreign];
    "#,
    );
    vm.eval(r#"
        const n = Node.prototype;
        for (let i = 0; i < nodeAliases.length; i++) {
          const canonical = nodeAliasTargets[i], alias = nodeAliases[i];
          for (const name of ['ownerDocument', 'parentNode', 'firstChild', 'lastChild']) {
            const getter = Object.getOwnPropertyDescriptor(n, name).get;
            assertAlias(getter.call(alias) === getter.call(canonical), 'foreign ' + name + ' ' + i);
          }
          assertAlias(n.getRootNode.call(alias) === n.getRootNode.call(canonical), 'foreign root ' + i);
          const clone = n.cloneNode.call(alias, true), canonicalClone = n.cloneNode.call(canonical, true);
          assertAlias(Object.getPrototypeOf(clone) === Object.getPrototypeOf(canonicalClone), 'foreign clone realm ' + i);
        }
        const doc = nodeAliasTargets[2], documentAlias = nodeAliases[2];
        const defaultView = Object.getOwnPropertyDescriptor(Document.prototype, 'defaultView');
        assertAlias(defaultView.get.call(documentAlias) === doc.defaultView, 'foreign defaultView identity');
        const forms = Object.getOwnPropertyDescriptor(Document.prototype, 'forms');
        assertAlias(Object.getPrototypeOf(forms.get.call(documentAlias)) === Object.getPrototypeOf(doc.forms),
                    'foreign collection realm');
        assertAlias(aliasTraps === 0, 'foreign receiver lookup ran traps');
    "#).unwrap();
    assert_node_private_state_is_backing_only(&mut vm);
}

#[test]
fn peer_connection_close_updates_the_registered_target_and_guards_channel_creation() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new RTCPeerConnection()];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const Type = RTCPeerConnection;
  const proto = Type.prototype;
  assertAlias(read(Type, 'signalingState') === 'stable', 'initial');
  assertAlias(read(Type, 'localDescription') === null, 'description');
  proto.close.call(alias);
  assertAlias(target.signalingState === 'closed', 'target');
  assertAlias(read(Type, 'connectionState') === 'closed', 'wrapper');
  let result;
  try { proto.createDataChannel.call(alias, 'late'); } catch (e) { result = e.name; }
  assertAlias(result === 'InvalidStateError', 'late channel ' + result);
  reject(() => read(Type, 'signalingState', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_text_encoder_aliases_keep_the_encoding_label_and_utf8_operations() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new TextEncoder()];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(TextEncoder, 'encoding') === 'utf-8', 'encoding');
  const bytes = TextEncoder.prototype.encode.call(alias,'é');
  assertAlias(bytes.join() === '195,169', 'encode');
  const out = new Uint8Array(2);
  const result = TextEncoder.prototype.encodeInto.call(alias,'éx',out);
  assertAlias(result.read === 1 && result.written === 2 && out.join() === bytes.join(), 'encodeInto');
  reject(() => read(TextEncoder, 'encoding', new Proxy(target, {})));
  reject(() => read(TextEncoder, 'encoding', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_alias_dom_calls_reject_author_and_revoked_proxies_without_traps() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodeAliasTargets = [detached.createTextNode('text'), new Event('non-node')];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        const author = new Proxy(nodeAliases[0], aliasHandlerTemplate);
        const revoked = Proxy.revocable(nodeAliases[0], aliasHandlerTemplate);
        revoked.revoke();
        const nodeValue = Object.getOwnPropertyDescriptor(n, 'nodeValue');
        const textContent = Object.getOwnPropertyDescriptor(n, 'textContent');
        const reject = call => {
          let rejected = false;
          try { call(); } catch (error) { rejected = error instanceof TypeError; }
          assertAlias(rejected, 'invalid node identity was accepted');
        };
        for (const invalid of [author, revoked.proxy, revokedNodeAlias, nodeAliases[1]]) {
          reject(() => n.appendChild.call(document.body, invalid));
          reject(() => n.contains.call(document.body, invalid));
          reject(() => n.isSameNode.call(nodeAliasTargets[0], invalid));
          reject(() => n.isEqualNode.call(nodeAliasTargets[0], invalid));
          reject(() => n.cloneNode.call(invalid));
          reject(() => n.getRootNode.call(invalid));
          reject(() => nodeValue.set.call(invalid, 'invalid'));
          reject(() => textContent.set.call(invalid, 'invalid'));
        }
        assertAlias(nodeAliasTargets[0].data === 'text', 'invalid receiver changed backing');
        assertAlias(document.body.childNodes.length === 0, 'invalid argument changed tree');
        assertAlias(aliasTraps === 0, 'invalid identity resolution ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn input_event_target_range_snapshots_survive_borrowed_native_calls() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const node = document.createTextNode('abc');
        const range = new StaticRange({startContainer: node, startOffset: 1, endContainer: node, endOffset: 3});
        globalThis.nodeAliasTargets = [new InputEvent('beforeinput', {targetRanges: [range]}), node];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const ranges = InputEvent.prototype.getTargetRanges;
  const first = ranges.call(alias);
  const second = ranges.call(alias);
  assertAlias(first !== second && first.length === 1, 'fresh list');
  assertAlias(second[0].startContainer === nodeAliasTargets[1], 'same node');
  assertAlias(second[0].startOffset === 1 && second[0].endOffset === 3, 'offsets');
  first.pop();
  assertAlias(target.getTargetRanges().length === 1, 'retained list');
  reject(() => ranges.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn session_description_aliases_share_native_fields_and_create_independent_snapshots() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [new RTCSessionDescription({type:'offer',sdp:'v=0'})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(RTCSessionDescription, 'type') === 'offer', 'type');
  assertAlias(read(RTCSessionDescription, 'sdp') === target.sdp, 'sdp');
  const json = RTCSessionDescription.prototype.toJSON.call(alias);
  assertAlias(json.type === target.type && json.sdp === target.sdp, 'snapshot');
  json.sdp = 'changed';
  assertAlias(read(RTCSessionDescription, 'sdp') === 'v=0', 'isolated');
  reject(() => read(RTCSessionDescription, 'type', new Proxy(target, {})));
  reject(() => RTCSessionDescription.prototype.toJSON.call(revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn interaction_event_sources_retain_their_node_through_native_aliases() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const button = document.createElement('button');
        globalThis.nodeAliasTargets = [new CommandEvent('command', {source: button}),
          new ToggleEvent('toggle', {source: button}), new ToggleEvent('toggle'), button];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  assertAlias(read(CommandEvent, 'source') === target.source && target.source === nodeAliasTargets[3], 'command');
  assertAlias(read(ToggleEvent, 'source', nodeAliases[1]) === target.source, 'toggle');
  assertAlias(read(ToggleEvent, 'source', nodeAliases[2]) === null, 'missing');
  reject(() => read(ToggleEvent, 'source', alias));
  reject(() => read(CommandEvent, 'source', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_node_aliases_resolve_backing_without_running_author_traps() {
    let mut vm = new_parsed_test_vm(
        "https://node-native-aliases.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(
        r#"
        globalThis.aliasTraps = 0;
        globalThis.aliasHandlerTemplate = {
          get() { aliasTraps++; throw Error('get trap'); },
          getPrototypeOf() { aliasTraps++; throw Error('prototype trap'); }
        };
        const other = document.querySelector('#child').contentWindow;
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodeAliasTargets = [
          document, document.createElement('div'), document.createTextNode('text'),
          document.createDocumentFragment(), detached.createElement('select'),
          detached.createTextNode('detached'), other.document.createElement('div')
        ];
        globalThis.aliasOriginal = nodeAliasTargets[4];
        globalThis.aliasNonNode = new Event('node-alias');
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "nodeAliasTargets");
        let targets = global.get(scope, key.into()).unwrap();
        let targets = v8::Local::<v8::Array>::try_from(targets).unwrap();
        let key = crate::util::v8str(scope, "aliasHandlerTemplate");
        let template = global.get(scope, key.into()).unwrap();
        let template = v8::Local::<v8::Object>::try_from(template).unwrap();
        let key = crate::util::v8str(scope, "aliasNonNode");
        let non_node = global.get(scope, key.into()).unwrap();
        let non_node = v8::Local::<v8::Object>::try_from(non_node).unwrap();
        let handler = native_alias_handler(scope, template);
        let non_node = v8::Proxy::new(scope, non_node, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, non_node).unwrap();
        assert!(crate::web_api_interfaces::Event::is_instance(
            scope,
            non_node.into()
        ));
        assert!(
            crate::native_bridge::node_runtime_and_handle_from_object(scope, non_node.into())
                .is_err(),
        );
        assert!(
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                scope,
                non_node.into(),
            )
            .is_err(),
        );
        for index in 0..targets.length() {
            let target = targets.get_index(scope, index).unwrap();
            let target = v8::Local::<v8::Object>::try_from(target).unwrap();
            let expected = crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                scope, target,
            )
            .unwrap();
            let backing = moli_webapi_declare::web_api_object_target(scope, target).unwrap();
            let handler = native_alias_handler(scope, template);
            let proxy = v8::Proxy::new(scope, backing, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            assert_eq!(
                crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                    scope,
                    proxy.into(),
                )
                .unwrap(),
                expected,
                "native alias {index}",
            );
            let author = v8::Proxy::new(scope, proxy.into(), handler).unwrap();
            assert!(
                crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                    scope,
                    author.into(),
                )
                .is_err(),
                "author wrapper {index}",
            );
            author.revoke();
            assert!(
                crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                    scope,
                    author.into(),
                )
                .is_err(),
                "revoked wrapper {index}",
            );
            if index == 4 {
                let key = crate::util::v8str(scope, "aliasBeforeAdoption");
                assert_eq!(
                    global.create_data_property(scope, key.into(), proxy.into()),
                    Some(true)
                );
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("aliasTraps").unwrap(), "0");
    assert_eq!(
        vm.eval("document.adoptNode(aliasOriginal); document.body.appendChild(aliasOriginal); aliasOriginal.ownerDocument === document && aliasOriginal.isConnected").unwrap(),
        "true",
    );
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "aliasOriginal");
        let original = global.get(scope, key.into()).unwrap();
        let original = v8::Local::<v8::Object>::try_from(original).unwrap();
        let key = crate::util::v8str(scope, "aliasBeforeAdoption");
        let alias = global.get(scope, key.into()).unwrap();
        let alias = v8::Local::<v8::Object>::try_from(alias).unwrap();
        let expected =
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, original)
                .unwrap();
        assert_eq!(
            expected.0, host_ptr,
            "adoption reaches the current native host"
        );
        let host = unsafe { &*host_ptr };
        assert_eq!(
            host.dom_host().owner_document_handle(expected.1),
            Some(host.document_handle())
        );
        assert!(host.dom_host().is_connected_to_document(expected.1));
        assert_eq!(
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, alias)
                .unwrap(),
            expected,
            "an alias created before adoption follows the canonical native delegate",
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("aliasTraps").unwrap(), "0");
}

#[test]
fn collection_index_and_length_share_live_and_snapshot_targets() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const parent = document.createElement('section');
        parent.innerHTML = '<i></i>';
        globalThis.nodeAliasTargets = [parent.children, parent.childNodes, parent.querySelectorAll('i')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const parent = target[0].parentNode;
  parent.append('tail');
  parent.appendChild(document.createElement('b'));
  for (const [i, kind, length] of [[0, HTMLCollection, 2], [1, NodeList, 3], [2, NodeList, 1]]) {
    const list = nodeAliases[i];
    assertAlias(read(kind, 'length', list) === length, 'length ' + i);
    assertAlias(kind.prototype.item.call(list, 0) === parent.firstChild, 'item ' + i);
    assertAlias(kind.prototype.item.call(list, length) === null, 'past end ' + i);
  }
  reject(() => NodeList.prototype.item.call(alias, 0));
  reject(() => read(HTMLCollection, 'length', revokedNodeAlias));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_element_aliases_share_live_text_tracks_and_manual_track_insertion() {
    let mut vm = native_node_alias_test_vm(
        r#"
        globalThis.nodeAliasTargets = [document.createElement('video')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = nodeAliasTargets;
  const [alias] = nodeAliases;
  const read = (type, key, value = alias) =>
    Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
  const reject = f => {
    try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
    throw Error('expected TypeError');
  };
  const list = read(HTMLMediaElement, 'textTracks');
  assertAlias(list === target.textTracks, 'same list');
  const first = target.addTextTrack('captions', 'English', 'en');
  const second = HTMLMediaElement.prototype.addTextTrack.call(alias,'subtitles','French','fr');
  assertAlias(list.length === 2 && list[0] === first && list[1] === second, 'live order');
  assertAlias(read(HTMLMediaElement,'textTracks') === list, 'retained');
  reject(() => read(HTMLMediaElement, 'textTracks', new Proxy(target, {})));
  reject(() => HTMLMediaElement.prototype.addTextTrack.call(revokedNodeAlias, 'captions'));
  assertAlias(aliasTraps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_receiver_reads_only_branded_targets_and_preserves_attr_and_detached_nodes() {
    let mut vm = native_node_alias_test_vm(
        r#"
        const doc = document.implementation.createHTMLDocument('');
        const frame = document.body.appendChild(document.createElement('iframe'));
        const owner = frame.contentDocument.createElement('div');
        owner.setAttribute('data-y', 'attached');
        const foreignDoc = frame.contentDocument.implementation.createHTMLDocument('');
        const foreignSpan = foreignDoc.createElement('span');
        for (const node of [owner, foreignSpan]) {
          assertAlias(node instanceof frame.contentWindow.Node && !(node instanceof Node),
                      'expected a child realm receiver');
        }
        globalThis.nodeAliasTargets = [
          document.body, document.createTextNode('x'), document.createAttribute('data-x'),
          doc.createElement('span'), doc.createDocumentFragment(), owner.getAttributeNode('data-y'),
          owner, foreignSpan
        ];
        "#,
    );
    vm.eval(
        r#"
        const type = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
        const name = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeName').get;
        const types = [1, 3, 2, 1, 11, 2, 1, 1];
        const names = ['BODY', '#text', 'data-x', 'SPAN', '#document-fragment', 'data-y', 'DIV', 'SPAN'];
        Object.setPrototypeOf(nodeAliasTargets[2], null);
        for (const nodes of [nodeAliasTargets, nodeAliases]) {
          nodes.forEach((node, i) => {
            assertAlias(type.call(node) === types[i], 'wrong type ' + i);
            assertAlias(name.call(node) === names[i], 'wrong name ' + i);
            assertAlias(Node.prototype.isSameNode.call(node, nodeAliasTargets[i]), 'wrong identity ' + i);
          });
        }
        const value = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeValue').get;
        const attr = nodeAliasTargets[5];
        assertAlias(value.call(nodeAliases[5]) === 'attached', 'foreign Attr value');
        attr.ownerElement.removeAttributeNode(attr);
        assertAlias(attr.ownerElement === null && value.call(nodeAliases[5]) === 'attached',
                    'detached Attr value');
        for (const invalid of [Object.create(document.body), new Proxy(document.body, aliasHandlerTemplate),
                               revokedNodeAlias, document.body.classList]) {
          let rejected = false;
          try { type.call(invalid); } catch (e) { rejected = e instanceof TypeError; }
          assertAlias(rejected, 'invalid receiver accepted');
        }
        assertAlias(aliasTraps === 0, 'trap fired');
        "#,
    ).unwrap();
}
