use super::*;

fn borrowed_receiver_vm(setup: &str) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm("https://borrowed-receivers.test/", "<!doctype html>");
    vm.eval(&format!("(() => {{\n{setup}\n}})()")).unwrap();
    vm.eval(
        r#"
        let traps = 0;
        const trap = () => { traps++; throw Error('unexpected Proxy trap'); };
        const handler = {get: trap, getPrototypeOf: trap};
        globalThis.wrappers = receivers.map(value => new Proxy(value, handler));
        const revoked = Proxy.revocable(receivers[0], handler);
        revoked.revoke();
        const revokedReceiver = revoked.proxy;
        const check = (condition, message) => {
          if (!condition) throw Error(message);
        };
        const read = (type, key, value = receivers[0]) =>
          Object.getOwnPropertyDescriptor(type.prototype, key).get.call(value);
        const write = (type, key, value, receiver = receivers[0]) =>
          Object.getOwnPropertyDescriptor(type.prototype, key).set.call(receiver, value);
        const reject = f => {
          try { f(); } catch (e) { if (e instanceof TypeError) return; throw e; }
          throw Error('expected TypeError');
        };
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for (name, valid) in [("receivers", true), ("wrappers", false)] {
            let key = crate::util::v8str(scope, name);
            let values = global.get(scope, key.into()).unwrap();
            let values = v8::Local::<v8::Array>::try_from(values).unwrap();
            for index in 0..values.length() {
                let value = values.get_index(scope, index).unwrap();
                let object = v8::Local::<v8::Object>::try_from(value).unwrap();
                assert_eq!(
                    moli_webapi_declare::WebApiInstance::from_object(scope, object).is_some(),
                    valid,
                    "{name}[{index}]"
                );
            }
        }
        Ok(())
    })
    .unwrap();
    vm
}

fn assert_proxies_have_no_node_state(vm: &mut StandaloneScriptVmHarness) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "wrappers");
        let objects = global.get(scope, key.into()).unwrap();
        let objects = v8::Local::<v8::Array>::try_from(objects).unwrap();
        for index in 0..objects.length() {
            let object = objects.get_index(scope, index).unwrap();
            let object = v8::Local::<v8::Object>::try_from(object).unwrap();
            for slot in [
                crate::native_bridge::document::DETACHED_STATE_SLOT,
                crate::native_bridge::document::DETACHED_NATIVE_HANDLE_SLOT,
                crate::native_bridge::document::DETACHED_LIVE_DELEGATE_SLOT,
                "__moliNamedNodeMapCache",
                "__moliAttrObjectCache",
                "__moliAriaElementReference:aria-controls",
                "__moliAriaElementReferenceArrayCache:aria-controls",
                "__moliDetachedDOMImplementation",
                "__moliDocumentAssociatedWindow",
            ] {
                assert!(
                    crate::util::get_private_value(scope, object, slot).is_none(),
                    "wrappers[{index}] must not own {slot}"
                );
            }
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn event_core_attributes_and_dispatch_flags_share_native_state() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new Event('start', {bubbles: true, cancelable: true})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const proto = Event.prototype;
  check(read(Event, 'type') === 'start' && read(Event, 'bubbles'), 'initial');
  check(read(Event, 'timeStamp') === target.timeStamp, 'time');
  proto.preventDefault.call(target);
  check(target.defaultPrevented && !read(Event, 'returnValue'), 'cancel');
  proto.stopPropagation.call(target);
  check(target.cancelBubble && read(Event, 'cancelBubble'), 'stop');
  proto.initEvent.call(target, 'next', false, true);
  check(target.type === 'next' && !target.bubbles && !target.defaultPrevented, 'reset');
  write(Event, 'returnValue', false);
  check(target.defaultPrevented, 'legacy cancellation');
  reject(() => proto.stopPropagation.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn attr_arguments_share_their_native_state_when_attached_and_removed() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const attr = document.createAttribute('data-test');
        attr.value = 'before';
        globalThis.receivers = [attr];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const el = document.createElement('div');
  check(el.setAttributeNode(target) === null, 'attach');
  check(el.getAttributeNode('data-test') === target, 'canonical attribute');
  check(read(Attr, 'ownerElement') === el, 'owner');
  check(el.setAttributeNodeNS(target) === target, 'same owner');
  el.setAttribute('data-test', 'after');
  check(target.value === 'after', 'backing');
  check(el.removeAttributeNode(target) === target && !target.ownerElement, 'detach');
  reject(() => el.setAttributeNode(wrappers[0]));
  reject(() => el.setAttributeNode(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_type_keeps_attribute_identity_during_mutation_and_adoption() {
    let mut vm = borrowed_receiver_vm(
        r#"
          const detached = document.implementation.createHTMLDocument('');
          const owner = detached.createElement('div');
          const attr = detached.createAttributeNS('urn:sample', 'p:item');
          globalThis.receivers = [attr, owner, document.createTextNode('x'), document];
        "#,
    );
    vm.eval(
        r#"
          const nodeType = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
          const [attr, owner] = receivers;
          for (const [i, expected] of [2, 1, 3, 9].entries()) {
            check(nodeType.call(receivers[i]) === expected, 'node kind ' + expected);
            reject(() => nodeType.call(wrappers[i]));
          }
          owner.setAttributeNodeNS(attr);
          check(nodeType.call(attr) === 2 && attr.ownerElement === owner, 'attached');
          owner.removeAttributeNode(attr);
          check(nodeType.call(attr) === 2 && attr.ownerElement === null, 'removed');
          const adopted = document.adoptNode(owner);
          check(nodeType.call(adopted) === 1, 'adopted node');
          Object.setPrototypeOf(attr, null);
          check(nodeType.call(attr) === 2, 'modified prototype');
          let failure;
          try { adopted.appendChild(attr); } catch (e) { failure = e; }
          check(failure?.name === 'HierarchyRequestError', 'Attr cannot be a child');
          check(traps === 0, 'invoked a receiver proxy');
        "#,
    )
    .unwrap();
}

#[test]
fn borrowed_attribute_reads_follow_the_current_native_handle() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const live = document.createElement('div');
        live.setAttribute('data-role', 'live');
        const get = Element.prototype.getAttribute;
        if (get.call(live, 'data-role') !== 'live') throw Error('initial live lookup');
        const detached = document.implementation.createHTMLDocument('');
        const local = detached.createElement('div');
        local.setAttribute('data-role', 'detached');
        const parsed = new DOMParser().parseFromString(
          '<body><div data-role="parsed"></div>', 'text/html');
        globalThis.receivers = [live, local, parsed.body.firstChild];
    "#,
    );
    vm.eval(
        r#"
        const get = Element.prototype.getAttribute;
        const has = Element.prototype.hasAttribute;
        for (const [i, role] of ['live', 'detached', 'parsed'].entries()) {
          const node = receivers[i];
          check(get.call(node, 'data-role') === role, 'read ' + role);
          reject(() => get.call(wrappers[i], 'data-role'));
          node.removeAttribute('data-role');
          check(!has.call(node, 'data-role'), 'remove ' + role);
          node.setAttribute('data-role', role);
        }
        for (const node of receivers.slice(1)) {
          const old = get.call(node, 'data-role');
          const adopted = document.adoptNode(node);
          check(get.call(adopted, 'data-role') === old, 'adopt ' + old);
          adopted.setAttribute('data-role', 'adopted');
          check(get.call(adopted, 'data-role') === 'adopted', 'update ' + old);
        }
        check(get.call(receivers[0], 'data-role') === 'live', 'live after adoption');
        check(traps === 0, 'lookup ran traps');
    "#,
    )
    .unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn native_node_factories_keep_private_state_only_on_backing_objects() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const parsed = new DOMParser().parseFromString(
          '<!doctype html><body><x-native></x-native><select><option>one</option></select>', 'text/html');
        globalThis.receivers = [
          detached.createElement('select'), parsed.body.firstChild, parsed.body.lastChild,
          detached.createTextNode('text'), detached.createDocumentFragment()
        ];
    "#,
    );
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let values = global
            .get(scope, crate::util::v8str(scope, "receivers").into())
            .unwrap();
        let values = v8::Local::<v8::Array>::try_from(values).unwrap();
        for index in 0..3 {
            let object =
                v8::Local::<v8::Object>::try_from(values.get_index(scope, index).unwrap()).unwrap();
            assert!(!object.is_proxy(), "unexpected proxy for factory {index}");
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
            assert_eq!(object, backing);
        }
        Ok(())
    })
    .unwrap();
    assert_proxies_have_no_node_state(&mut vm);
    vm.eval(r#"
        const n = Node.prototype;
        const text = Object.getOwnPropertyDescriptor(n, 'textContent');
        for (let i = 0; i < receivers.length; i++) {
          const original = receivers[i];
          check(n.getRootNode.call(original) === original.getRootNode(), 'factory root ' + i);
          check(n.isEqualNode.call(n.cloneNode.call(original, true), original.cloneNode(true)), 'factory clone ' + i);
          text.set.call(original, 'updated');
          check(original.textContent === 'updated', 'factory state ' + i);
        }
        check(traps === 0, 'factory state lookup ran traps');
    "#).unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn pointer_event_sequence_accessors_copy_target_samples() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const point = new PointerEvent('pointermove', {pointerId: 8, clientX: 11});
        const event = new PointerEvent('pointermove', {coalescedEvents: [point], predictedEvents: [point]});
        globalThis.receivers = [event, point];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  for (const key of ['getPredictedEvents', 'getCoalescedEvents']) {
    const get = PointerEvent.prototype[key];
    const first = get.call(target);
    check(first.length === 1 && first[0] === receivers[1], key);
    first.pop();
    const second = get.call(target);
    check(second.length === 1 && second[0] === target[key]()[0], 'snapshot ' + key);
    reject(() => get.call(new MouseEvent('move')));
    reject(() => get.call(revokedReceiver));
  }
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn memory_info_accessors_read_the_original_heap_sample() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [performance.memory];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const type = {prototype: Object.getPrototypeOf(target)};
  for (const key of ['jsHeapSizeLimit','totalJSHeapSize','usedJSHeapSize']) {
    check(typeof target[key] === 'number' && read(type, key) === target[key], key);
  }
  reject(() => read(type, 'usedJSHeapSize', wrappers[0]));
  reject(() => read(type, 'jsHeapSizeLimit', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_arguments_preserve_native_identity() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.receivers = [
          detached.createElement('span'), detached.createElement('i'), detached.body
        ];
        receivers[0].textContent = 'child';
    "#,
    );
    vm.eval(
        r#"
        const [child, sibling, parent] = receivers;
        const n = Node.prototype;
        check(n.appendChild.call(parent, child) === child, 'append return identity');
        check(parent.firstChild === child, 'append reuses canonical node');
        check(n.isSameNode.call(child, parent.firstChild), 'same detached handle');
        check(n.isEqualNode.call(child, parent.firstChild), 'equal detached node');
        check(n.contains.call(parent, child), 'contains canonical node');
        check(n.insertBefore.call(parent, sibling, child) === sibling,
                    'insert return identity');
        check(parent.firstChild === sibling && parent.lastChild === child &&
                    parent.childNodes.length === 2, 'insert reuses existing handles');
        check(n.removeChild.call(parent, child) === child, 'remove return identity');
        check(child.parentNode === null && parent.childNodes.length === 1, 'remove child');
        check(n.appendChild.call(document.body, child) === child, 'live append return identity');
        check(document.body.firstChild === child && child.ownerDocument === document,
                    'live append must adopt the existing handle');
        check(n.insertBefore.call(document.body, sibling, child) === sibling,
                    'live insert return identity');
        check(document.body.firstChild === sibling && document.body.lastChild === child &&
                    document.body.childNodes.length === 2 && parent.childNodes.length === 0,
                    'live insert must move existing nodes');
        check(traps === 0, 'argument resolution ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn media_session_borrowed_members_update_the_original_window_owned_session() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [navigator.mediaSession];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const proto = MediaSession.prototype;
  check(read(MediaSession, 'playbackState') === 'none', 'initial');
  write(MediaSession, 'playbackState', 'playing');
  check(target.playbackState === 'playing', 'write');
  target.playbackState = 'paused';
  check(read(MediaSession, 'playbackState') === 'paused', 'read');
  proto.setActionHandler.call(target, 'play', () => {});
  proto.setActionHandler.call(target, 'play', null);
  proto.setPositionState.call(target, {duration: 12, position: 1});
  reject(() => proto.setPositionState.call(target, {duration: 1, position: 5}));
  reject(() => proto.setPositionState.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn ice_candidate_borrowed_members_preserve_parsed_fields_and_signal_only_original_values() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new RTCIceCandidate({
          candidate: 'candidate:abc 1 udp 123 192.0.2.1 5555 typ host',
          sdpMid: 'video', usernameFragment: 'fragment'
        })];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = receivers;
  for (const key of ['candidate', 'sdpMid', 'sdpMLineIndex', 'foundation', 'component',
                    'priority', 'address', 'protocol', 'port', 'type', 'tcpType',
                    'relatedAddress', 'relatedPort', 'usernameFragment', 'relayProtocol', 'url']) {
    check(read(RTCIceCandidate, key) === target[key], key);
  }
  check(read(RTCIceCandidate, 'foundation') === 'abc', 'parsed');
  check(read(RTCIceCandidate, 'port') === 5555, 'port');
  const json = RTCIceCandidate.prototype.toJSON.call(target);
  check(Object.keys(json).sort().join() === 'candidate,sdpMLineIndex,sdpMid,usernameFragment', 'fields');
  check(json.sdpMLineIndex === null && json.sdpMid === 'video', 'signal');
  check(json.usernameFragment === 'fragment' && json.candidate === target.candidate, 'raw');
  reject(() => read(RTCIceCandidate, 'candidate', wrappers[0]));
  reject(() => RTCIceCandidate.prototype.toJSON.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_borrowed_setters_update_backing() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const element = detached.createElement('div');
        element.appendChild(detached.createElement('span'));
        globalThis.receivers = [detached.createTextNode('old'), element];
    "#,
    );
    vm.eval(
        r#"
        const [text, element] = receivers;
        const nodeValue = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeValue');
        const textContent = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
        nodeValue.set.call(text, 'node value');
        check(text.data === 'node value', 'nodeValue did not update backing');
        check(nodeValue.get.call(text) === 'node value', 'nodeValue readback');
        textContent.set.call(text, 'text content');
        check(text.data === 'text content', 'textContent did not update CharacterData');
        textContent.set.call(element, 'replacement');
        check(element.textContent === 'replacement' && element.childNodes.length === 1 &&
                    element.firstChild.nodeType === 3, 'textContent did not replace children');
        textContent.set.call(element, null);
        check(element.childNodes.length === 0, 'textContent did not clear children');
        check(traps === 0, 'setter ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn declared_event_payloads_retain_object_identity_and_subclass_checks() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const data = {value: 7};
        globalThis.receivers = [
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
  const [target] = receivers;
  check(read(MessageEvent, 'data') === target.data, 'data');
  check(read(MessageEvent, 'lastEventId') === '42', 'id');
  check(read(ErrorEvent, 'error', receivers[1]) === target.data, 'error');
  check(read(ErrorEvent, 'lineno', receivers[1]) === 9, 'line');
  check(read(StorageEvent, 'oldValue', receivers[2]) === 'previous', 'old value');
  check(read(PopStateEvent, 'state', receivers[3]) === target.data, 'state');
  check(read(KeyboardEvent, 'code', receivers[4]) === 'KeyA', 'key');
  reject(() => read(InputEvent, 'data', target));
  reject(() => read(MessageEvent, 'origin', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn clipboard_item_borrowed_members_retain_presentation_and_type_list_identity() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new ClipboardItem({'text/plain':'sample'}, {presentationStyle:'inline'})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  check(read(ClipboardItem, 'types') === target.types, 'same list');
  check(target.types[0] === 'text/plain', 'format');
  check(read(ClipboardItem, 'presentationStyle') === 'inline', 'style');
  reject(() => read(ClipboardItem, 'types', wrappers[0]));
  reject(() => read(ClipboardItem, 'presentationStyle', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn legacy_ui_initializers_preserve_detail_coordinates_and_composition_payloads() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new UIEvent('a'), new MouseEvent('b'),
          new CompositionEvent('c'), new KeyboardEvent('d')];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = receivers;
  UIEvent.prototype.initUIEvent.call(target, 'view', true, false, window, 7);
  check(target.type === 'view' && target.detail === 7 && target.view === window, 'ui');
  MouseEvent.prototype.initMouseEvent.call(receivers[1], 'click', true, true, window, 1, 0, 0, 12, 9);
  check(receivers[1].clientX === 12 && receivers[1].clientY === 9, 'mouse');
  CompositionEvent.prototype.initCompositionEvent.call(receivers[2], 'compositionend', false, false, window, 'abc');
  check(receivers[2].data === 'abc', 'composition');
  KeyboardEvent.prototype.initKeyboardEvent.call(receivers[3], 'keydown', true, true, window, 'x', 0);
  check(receivers[3].type === 'keydown' && receivers[3].bubbles, 'keyboard');
  reject(() => UIEvent.prototype.initUIEvent.call(revokedReceiver, 'rejected'));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_borrowed_clone_and_root_preserve_detached_semantics() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const html = document.implementation.createHTMLDocument('detached clone');
        const xml = new DOMParser().parseFromString('<root><child>xml</child></root>', 'text/xml');
        const element = html.createElement('span');
        element.textContent = 'html';
        html.body.appendChild(element);
        const fragment = html.createDocumentFragment();
        fragment.appendChild(html.createTextNode('fragment'));
        globalThis.receivers = [html, xml, element, html.createTextNode('orphan'), fragment];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        for (let i = 0; i < receivers.length; i++) {
          const original = receivers[i];
          check(n.getRootNode.call(original) === original.getRootNode(), 'root identity ' + i);
          check(n.getRootNode.call(original, {composed: true}) === original.getRootNode(),
                      'composed root identity ' + i);
          for (const deep of [false, true]) {
            const canonicalClone = original.cloneNode(deep);
            const borrowedClone = n.cloneNode.call(original, deep);
            check(borrowedClone !== original && borrowedClone !== canonicalClone, 'fresh clone ' + i);
            check(n.isEqualNode.call(canonicalClone, borrowedClone), 'clone contents ' + i);
            check(Object.getPrototypeOf(canonicalClone) === Object.getPrototypeOf(borrowedClone),
                        'clone prototype ' + i);
            if (original.nodeType === 9) {
              check(borrowedClone.contentType === original.contentType, 'clone content type ' + i);
              check(borrowedClone.characterSet === original.characterSet, 'clone character set ' + i);
              check(borrowedClone.ownerDocument === null, 'document clone owner ' + i);
            } else {
              check(borrowedClone.ownerDocument === original.ownerDocument, 'clone owner ' + i);
            }
          }
        }
        check(traps === 0, 'clone or getRootNode ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn clipboard_event_borrowed_members_preserve_transfer_and_change_payload_identity() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const store = new DataTransfer();
        store.setData('text/plain', 'note');
        globalThis.receivers = [
          new ClipboardEvent('copy', {clipboardData: store}),
          new ClipboardChangeEvent('clipboardchange', {types: ['text/plain'], changeId: 42n})
        ];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const data = read(ClipboardEvent, 'clipboardData');
  check(data === target.clipboardData && data.getData('text/plain') === 'note', 'transfer');
  const change = receivers[1];
  const types = read(ClipboardChangeEvent, 'types', change);
  check(types === receivers[1].types && Object.isFrozen(types), 'types');
  check(read(ClipboardChangeEvent, 'changeId', change) === 42n, 'change');
  reject(() => read(ClipboardChangeEvent, 'types', target));
  reject(() => read(ClipboardEvent, 'clipboardData', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn motion_vector_borrowed_members_keep_their_components_and_distinct_interface_brands() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const motion = new DeviceMotionEvent('devicemotion', {
          acceleration: {x:3, y:-2}, rotationRate: {alpha:7, gamma:1}
        });
        globalThis.receivers = [motion.acceleration, motion.rotationRate, motion];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  check(read(DeviceMotionEvent,'acceleration',receivers[2]) === target, 'event payload');
  const a = Object.getPrototypeOf(target).constructor;
  const r = Object.getPrototypeOf(receivers[1]).constructor;
  check(read(a,'x') === 3 && read(a,'y') === -2 && read(a,'z') === null, 'acceleration');
  check(read(r,'alpha',receivers[1]) === 7 && read(r,'gamma',receivers[1]) === 1, 'rotation');
  reject(() => read(a, 'x', receivers[1]));
  reject(() => read(r, 'alpha'));
  reject(() => read(a, 'x', wrappers[0]));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn detached_node_borrowed_members_follow_adoption_through_dom_methods() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.receivers = [detached.createElement('select'), detached.createElement('div')];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        const textContent = Object.getOwnPropertyDescriptor(n, 'textContent');
        for (let i = 0; i < receivers.length; i++) {
          const original = receivers[i];
          const prototype = Object.getPrototypeOf(original);
          Object.setPrototypeOf(original, null);
          check(n.getRootNode.call(original) === original, 'root before adoption');
          check(document.adoptNode(original) === original, 'adopt return identity');
          check(n.appendChild.call(document.body, original) === original, 'append adopted node');
          check(document.body.lastChild === original, 'adoption keeps canonical wrapper');
          check(n.isSameNode.call(document.body.lastChild, original), 'identity after adoption');
          check(n.contains.call(document.body, original), 'live contains adopted node');
          check(n.getRootNode.call(original) === document, 'live root after adoption');
          textContent.set.call(original, 'adopted');
          Object.setPrototypeOf(original, prototype);
          check(original.textContent === 'adopted' && original.ownerDocument === document &&
                      original.isConnected, 'live mutation through borrowed setter');
        }
        check(document.body.childNodes.length === 2, 'adoption duplicated a node');
        check(traps === 0, 'adoption ran a trap');
    "#,
    )
    .unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn notification_display_fields_and_data_share_the_native_record() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new Notification('Calendar', {
          body: 'Meeting', data: {n: 2}, lang: 'zh', silent: true, requireInteraction: true
        })];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = receivers;
  for (const key of ['title', 'body', 'lang', 'silent', 'timestamp', 'data', 'requireInteraction', 'actions', 'vibrate']) {
    check(read(Notification, key) === target[key], key);
  }
  check(read(Notification, 'data').n === 2 && read(Notification, 'body') === 'Meeting', 'payload');
  reject(() => read(Notification, 'body', {}));
  reject(() => read(Notification, 'title', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn devicechange_handler_borrowed_members_use_the_native_media_devices_listener_list() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [navigator.mediaDevices];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const key = 'ondevicechange';
  const set = Object.getOwnPropertyDescriptor(MediaDevices.prototype, key).set;
  const seen = [];
  target.ondevicechange = () => seen.push('original');
  check(read(MediaDevices, key) === target.ondevicechange, 'shared');
  set.call(target, () => seen.push('replacement'));
  target.dispatchEvent(new Event('devicechange'));
  set.call(target, null);
  target.dispatchEvent(new Event('devicechange'));
  check(target.ondevicechange === null && seen.join() === 'replacement', 'delivery');
  reject(() => read(MediaDevices, key, wrappers[0]));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn lazy_performance_subobjects_preserve_cached_identity_with_borrowed_getters() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [performance];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  for (const key of ['timing', 'navigation', 'eventCounts']) {
    const first = read(Performance, key);
    check(first === target[key] && first === read(Performance, key, target), key);
    check(typeof first === 'object' && first !== null, 'value ' + key);
  }
  reject(() => read(Performance, 'timing', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_node_caches_preserve_canonical_attribute_identity() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        const select = detached.createElement('select');
        select.setAttribute('data-owner', 'before');
        globalThis.receivers = [select, detached];
    "#,
    );
    vm.eval(r#"
        const [element, doc] = receivers;
        const attributes = Object.getOwnPropertyDescriptor(Element.prototype, 'attributes');
        check(attributes.get.call(element) === element.attributes, 'shared NamedNodeMap');
        const attr = Element.prototype.getAttributeNode.call(element, 'data-owner');
        check(attr === element.getAttributeNode('data-owner'), 'shared Attr cache');
        check(attr.ownerElement === element, 'canonical Attr owner');
        Element.prototype.setAttribute.call(element, 'data-owner', 'after');
        check(attr.value === 'after', 'cached Attr follows native mutation');
        const added = doc.createAttribute('data-added');
        Element.prototype.setAttributeNode.call(element, added);
        check(added.ownerElement === element, 'setAttributeNode canonical owner');
        check(element.setAttributeNode(added) === added, 'same Attr through canonical receiver');
        check(Element.prototype.removeAttributeNode.call(element, added) === added && added.ownerElement === null,
                    'remove Attr through borrowed method');
        const controls = Object.getOwnPropertyDescriptor(Element.prototype, 'ariaControlsElements');
        const references = [element];
        controls.set.call(element, references);
        check(element.ariaControlsElements === controls.get.call(element) && controls.get.call(element)[0] === element,
                    'shared ARIA references');
        controls.set.call(element, null);
        check(controls.get.call(element) === null, 'ARIA references clear through canonical node');
        const implementation = Object.getOwnPropertyDescriptor(Document.prototype, 'implementation');
        check(implementation.get.call(doc) === doc.implementation, 'shared DOMImplementation');
        check(traps === 0, 'cache lookup ran traps');
    "#).unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn user_timing_detail_retains_entry_identity_with_borrowed_members() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [
          new PerformanceMark('start', {detail: {label: 'first'}}),
          performance.measure('end', {start: 0, detail: {label: 'second'}})
        ];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = receivers;
  check(read(PerformanceMark, 'detail') === target.detail && target.detail.label === 'first', 'mark');
  const measure = read(PerformanceMeasure, 'detail', receivers[1]);
  check(measure === receivers[1].detail && measure.label === 'second', 'measure');
  reject(() => read(PerformanceMeasure, 'detail', target));
  reject(() => read(PerformanceMark, 'detail', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_bar_borrowed_members_resolve_visibility_through_their_window_owner() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [locationbar, menubar, personalbar, scrollbars, statusbar, toolbar];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  for (const [i,bar] of receivers.entries()) {
    check(read(BarProp, 'visible', receivers[i]) === bar.visible, 'owner '+i);
  }
  check(read(BarProp, 'visible') === target.visible, 'location');
  reject(() => read(BarProp, 'visible', wrappers[0]));
  reject(() => read(BarProp, 'visible', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_node_observers_report_canonical_targets() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.receivers = [detached.createElement('select')];
    "#,
    );
    vm.eval(
        r#"
        const element = receivers[0];
        const observer = new MutationObserver(() => {});
        observer.observe(element, {attributes: true, childList: true});
        Element.prototype.setAttribute.call(element, 'data-observed', 'yes');
        const option = element.ownerDocument.createElement('option');
        Node.prototype.appendChild.call(element, option);
        const records = observer.takeRecords();
        check(records.length === 2 && records.every(record => record.target === element),
                    'observer reports canonical target');
        check(records[1].addedNodes[0] === option, 'observer reports canonical added node');
        observer.disconnect();
        check(traps === 0, 'observe ran traps');
    "#,
    )
    .unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn select_options_mutations_follow_the_collection() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const select = document.createElement('select');
        select.innerHTML = '<option>A</option><option>B</option>';
        globalThis.receivers = [select.options, select];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const Type = HTMLOptionsCollection;
  const select = receivers[1];
  write(Type, 'selectedIndex', 1);
  check(read(Type, 'selectedIndex') === 1 && select.value === 'B', 'select B');
  Type.prototype.remove.call(target, 0);
  check(select.selectedIndex === 0 && target.length === 1, 'remove A');
  const c = document.createElement('option');
  Type.prototype.add.call(target, c);
  check(select.options[1] === c, 'add C');
  write(Type, 'length', 1);
  check(!c.parentNode && target.length === 1, 'truncate');
  let calls = 0;
  reject(() => write(Type, 'selectedIndex', {valueOf(){ calls++; return 0; }}, revokedReceiver));
  check(calls === 0, 'unexpected conversion');
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn image_data_borrowed_getters_expose_the_same_mutable_pixel_view() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new ImageData(3, 2)];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  for (const key of ['width', 'height', 'colorSpace', 'data']) {
    check(read(ImageData, key) === target[key], key);
  }
  read(ImageData, 'data')[5] = 321;
  check(target.data[5] === 255, 'clamped backing');
  reject(() => read(ImageData, 'data', wrappers[0]));
  reject(() => read(ImageData, 'width', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typed_om_scalar_setters_and_serialization_use_the_same_target() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new CSSUnitValue(2, 'px'), new CSSKeywordValue('auto')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const serialize = CSSStyleValue.prototype.toString;
  check(read(CSSUnitValue, 'unit') === 'px', 'unit');
  write(CSSUnitValue, 'value', 3.5);
  check(target.value === 3.5 && serialize.call(target) === '3.5px', 'number');
  reject(() => write(CSSUnitValue, 'value', Infinity));
  check(read(CSSUnitValue, 'value') === 3.5, 'preserve number');
  const key = receivers[1];
  write(CSSKeywordValue, 'value', 'none', key);
  check(receivers[1].value === 'none' && serialize.call(key) === 'none', 'keyword');
  reject(() => write(CSSKeywordValue, 'value', '', key));
  check(read(CSSKeywordValue, 'value', key) === 'none', 'preserve keyword');
  reject(() => read(CSSKeywordValue, 'value', target));
  reject(() => serialize.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_node_results_use_the_receivers_realm() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const frame = document.createElement('iframe');
        document.body.appendChild(frame);
        const foreign = frame.contentDocument;
        const element = foreign.createElement('div');
        element.appendChild(foreign.createElement('span'));
        foreign.body.appendChild(element);
        globalThis.receivers = [element, foreign.body, foreign];
    "#,
    );
    vm.eval(r#"
        const n = Node.prototype;
        for (let i = 0; i < receivers.length; i++) {
          const canonical = receivers[i];
          for (const name of ['ownerDocument', 'parentNode', 'firstChild', 'lastChild']) {
            const getter = Object.getOwnPropertyDescriptor(n, name).get;
            check(getter.call(canonical) === canonical[name], 'foreign ' + name + ' ' + i);
          }
          check(n.getRootNode.call(canonical) === canonical.getRootNode(), 'foreign root ' + i);
          const clone = n.cloneNode.call(canonical, true), canonicalClone = canonical.cloneNode(true);
          check(Object.getPrototypeOf(clone) === Object.getPrototypeOf(canonicalClone), 'foreign clone realm ' + i);
        }
        const doc = receivers[2];
        const defaultView = Object.getOwnPropertyDescriptor(Document.prototype, 'defaultView');
        check(defaultView.get.call(doc) === doc.defaultView, 'foreign defaultView identity');
        const forms = Object.getOwnPropertyDescriptor(Document.prototype, 'forms');
        check(Object.getPrototypeOf(forms.get.call(doc)) === Object.getPrototypeOf(doc.forms),
                    'foreign collection realm');
        check(traps === 0, 'foreign receiver lookup ran traps');
    "#).unwrap();
    assert_proxies_have_no_node_state(&mut vm);
}

#[test]
fn peer_connection_close_updates_the_target_and_guards_channel_creation() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new RTCPeerConnection()];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const Type = RTCPeerConnection;
  const proto = Type.prototype;
  check(read(Type, 'signalingState') === 'stable', 'initial');
  check(read(Type, 'localDescription') === null, 'description');
  proto.close.call(target);
  check(target.signalingState === 'closed', 'target');
  check(read(Type, 'connectionState') === 'closed', 'wrapper');
  let result;
  try { proto.createDataChannel.call(target, 'late'); } catch (e) { result = e.name; }
  check(result === 'InvalidStateError', 'late channel ' + result);
  reject(() => read(Type, 'signalingState', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn native_text_encoder_borrowed_members_keep_the_encoding_label_and_utf8_operations() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new TextEncoder()];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  check(read(TextEncoder, 'encoding') === 'utf-8', 'encoding');
  const bytes = TextEncoder.prototype.encode.call(target,'é');
  check(bytes.join() === '195,169', 'encode');
  const out = new Uint8Array(2);
  const result = TextEncoder.prototype.encodeInto.call(target,'éx',out);
  check(result.read === 1 && result.written === 2 && out.join() === bytes.join(), 'encodeInto');
  reject(() => read(TextEncoder, 'encoding', wrappers[0]));
  reject(() => read(TextEncoder, 'encoding', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_dom_calls_reject_author_and_revoked_proxies_without_traps() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const detached = document.implementation.createHTMLDocument('');
        globalThis.receivers = [detached.createTextNode('text'), new Event('non-node')];
    "#,
    );
    vm.eval(
        r#"
        const n = Node.prototype;
        const nested = new Proxy(wrappers[0], handler);
        const nodeValue = Object.getOwnPropertyDescriptor(n, 'nodeValue');
        const textContent = Object.getOwnPropertyDescriptor(n, 'textContent');
        for (const invalid of [wrappers[0], nested, revokedReceiver, receivers[1]]) {
          reject(() => n.appendChild.call(document.body, invalid));
          reject(() => n.contains.call(document.body, invalid));
          reject(() => n.isSameNode.call(receivers[0], invalid));
          reject(() => n.isEqualNode.call(receivers[0], invalid));
          reject(() => n.cloneNode.call(invalid));
          reject(() => n.getRootNode.call(invalid));
          reject(() => nodeValue.set.call(invalid, 'invalid'));
          reject(() => textContent.set.call(invalid, 'invalid'));
        }
        check(receivers[0].data === 'text', 'invalid receiver changed backing');
        check(document.body.childNodes.length === 0, 'invalid argument changed tree');
        check(traps === 0, 'invalid identity resolution ran a trap');
    "#,
    )
    .unwrap();
}

#[test]
fn input_event_target_range_snapshots_survive_borrowed_native_calls() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const node = document.createTextNode('abc');
        const range = new StaticRange({startContainer: node, startOffset: 1, endContainer: node, endOffset: 3});
        globalThis.receivers = [new InputEvent('beforeinput', {targetRanges: [range]}), node];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const ranges = InputEvent.prototype.getTargetRanges;
  const first = ranges.call(target);
  const second = ranges.call(target);
  check(first !== second && first.length === 1, 'fresh list');
  check(second[0].startContainer === receivers[1], 'same node');
  check(second[0].startOffset === 1 && second[0].endOffset === 3, 'offsets');
  first.pop();
  check(target.getTargetRanges().length === 1, 'retained list');
  reject(() => ranges.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn session_description_borrowed_members_share_native_fields_and_create_independent_snapshots() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [new RTCSessionDescription({type:'offer',sdp:'v=0'})];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  check(read(RTCSessionDescription, 'type') === 'offer', 'type');
  check(read(RTCSessionDescription, 'sdp') === target.sdp, 'sdp');
  const json = RTCSessionDescription.prototype.toJSON.call(target);
  check(json.type === target.type && json.sdp === target.sdp, 'snapshot');
  json.sdp = 'changed';
  check(read(RTCSessionDescription, 'sdp') === 'v=0', 'isolated');
  reject(() => read(RTCSessionDescription, 'type', wrappers[0]));
  reject(() => RTCSessionDescription.prototype.toJSON.call(revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn interaction_event_sources_retain_their_node_with_borrowed_getters() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const button = document.createElement('button');
        globalThis.receivers = [new CommandEvent('command', {source: button}),
          new ToggleEvent('toggle', {source: button}), new ToggleEvent('toggle'), button];
    "#,
    );
    let result = vm.eval(r#"
(() => {
  const [target] = receivers;
  check(read(CommandEvent, 'source') === target.source && target.source === receivers[3], 'command');
  check(read(ToggleEvent, 'source', receivers[1]) === target.source, 'toggle');
  check(read(ToggleEvent, 'source', receivers[2]) === null, 'missing');
  reject(() => read(ToggleEvent, 'source', target));
  reject(() => read(CommandEvent, 'source', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_handle_resolution_rejects_proxies_and_preserves_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://native-node-handles.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    vm.eval(
        r#"
        globalThis.traps = 0;
        const handler = {
          get() { traps++; throw Error('get trap'); },
          getPrototypeOf() { traps++; throw Error('prototype trap'); }
        };
        const other = document.querySelector('#child').contentWindow;
        const detached = document.implementation.createHTMLDocument('');
        globalThis.nodes = [
          document, document.createElement('div'), document.createTextNode('text'),
          document.createDocumentFragment(), detached.createElement('select'),
          detached.createTextNode('detached'), other.document.createElement('div')
        ];
        globalThis.original = nodes[4];
        globalThis.nonNode = new Event('non-node');
        globalThis.wrappers = nodes.map(node => Proxy.revocable(node, handler).proxy);
        void Object.setPrototypeOf(original, null);
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "nodes");
        let targets = global.get(scope, key.into()).unwrap();
        let targets = v8::Local::<v8::Array>::try_from(targets).unwrap();
        let key = crate::util::v8str(scope, "wrappers");
        let wrappers = global.get(scope, key.into()).unwrap();
        let wrappers = v8::Local::<v8::Array>::try_from(wrappers).unwrap();
        let key = crate::util::v8str(scope, "nonNode");
        let non_node = global.get(scope, key.into()).unwrap();
        let non_node = v8::Local::<v8::Object>::try_from(non_node).unwrap();
        assert!(crate::web_api_interfaces::Event::is_instance(
            scope, non_node
        ));
        assert!(
            crate::native_bridge::node_runtime_and_handle_from_object(scope, non_node).is_err(),
        );
        assert!(
            crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, non_node,)
                .is_err(),
        );
        for index in 0..targets.length() {
            let target = targets.get_index(scope, index).unwrap();
            let target = v8::Local::<v8::Object>::try_from(target).unwrap();
            assert!(
                crate::native_bridge::node_runtime_and_handle_from_object_or_detached(
                    scope, target,
                )
                .is_ok(),
                "node {index}"
            );
            let author = wrappers.get_index(scope, index).unwrap();
            let author = v8::Local::<v8::Proxy>::try_from(author).unwrap();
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
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("traps").unwrap(), "0");
    assert_eq!(
        vm.eval("document.adoptNode(original) === original && document.body.appendChild(original) === original && document.body.lastChild === original").unwrap(),
        "true",
    );
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "original");
        let original = global.get(scope, key.into()).unwrap();
        let original = v8::Local::<v8::Object>::try_from(original).unwrap();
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
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("traps").unwrap(), "0");
}

#[test]
fn collection_index_and_length_share_live_and_snapshot_targets() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const parent = document.createElement('section');
        parent.innerHTML = '<i></i>';
        globalThis.receivers = [parent.children, parent.childNodes, parent.querySelectorAll('i')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const parent = target[0].parentNode;
  parent.append('tail');
  parent.appendChild(document.createElement('b'));
  for (const [i, kind, length] of [[0, HTMLCollection, 2], [1, NodeList, 3], [2, NodeList, 1]]) {
    const list = receivers[i];
    check(read(kind, 'length', list) === length, 'length ' + i);
    check(kind.prototype.item.call(list, 0) === parent.firstChild, 'item ' + i);
    check(kind.prototype.item.call(list, length) === null, 'past end ' + i);
  }
  reject(() => NodeList.prototype.item.call(target, 0));
  reject(() => read(HTMLCollection, 'length', revokedReceiver));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn media_element_borrowed_members_share_live_text_tracks_and_manual_track_insertion() {
    let mut vm = borrowed_receiver_vm(
        r#"
        globalThis.receivers = [document.createElement('video')];
    "#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [target] = receivers;
  const list = read(HTMLMediaElement, 'textTracks');
  check(list === target.textTracks, 'same list');
  const first = target.addTextTrack('captions', 'English', 'en');
  const second = HTMLMediaElement.prototype.addTextTrack.call(target,'subtitles','French','fr');
  check(list.length === 2 && list[0] === first && list[1] === second, 'live order');
  check(read(HTMLMediaElement,'textTracks') === list, 'retained');
  reject(() => read(HTMLMediaElement, 'textTracks', wrappers[0]));
  reject(() => HTMLMediaElement.prototype.addTextTrack.call(revokedReceiver, 'captions'));
  check(traps === 0, 'unexpected proxy trap');
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_receiver_reads_only_branded_targets_and_preserves_attr_and_detached_nodes() {
    let mut vm = borrowed_receiver_vm(
        r#"
        const doc = document.implementation.createHTMLDocument('');
        const frame = document.body.appendChild(document.createElement('iframe'));
        const owner = frame.contentDocument.createElement('div');
        owner.setAttribute('data-y', 'attached');
        const foreignDoc = frame.contentDocument.implementation.createHTMLDocument('');
        const foreignSpan = foreignDoc.createElement('span');
        for (const node of [owner, foreignSpan]) {
          if (!(node instanceof frame.contentWindow.Node) || node instanceof Node) {
            throw Error('expected a child realm receiver');
          }
        }
        globalThis.receivers = [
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
        for (const detach of [false, true]) {
          receivers.forEach((node, i) => {
            const prototype = Object.getPrototypeOf(node);
            if (detach) Object.setPrototypeOf(node, null);
            check(type.call(node) === types[i], 'wrong type ' + i);
            check(name.call(node) === names[i], 'wrong name ' + i);
            if (detach) Object.setPrototypeOf(node, prototype);
            check(node.nodeType === types[i] && node.nodeName === names[i], 'direct reads ' + i);
          });
        }
        const value = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeValue').get;
        const attr = receivers[5];
        check(value.call(attr) === 'attached', 'foreign Attr value');
        attr.ownerElement.removeAttributeNode(attr);
        check(attr.ownerElement === null && value.call(attr) === 'attached',
                    'detached Attr value');
        for (const invalid of [Object.create(document.body), new Proxy(document.body, handler),
                               revokedReceiver, document.body.classList]) {
          let rejected = false;
          try { type.call(invalid); } catch (e) { rejected = e instanceof TypeError; }
          check(rejected, 'invalid receiver accepted');
        }
        check(traps === 0, 'trap fired');
        "#,
    ).unwrap();
}
