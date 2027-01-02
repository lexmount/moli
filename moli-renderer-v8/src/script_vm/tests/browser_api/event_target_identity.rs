use super::*;

#[test]
fn borrowed_event_target_methods_keep_dom_and_window_handle_identity() {
    let mut vm = new_parsed_test_vm(
        "https://event-target-handle-identity.test/",
        "<!doctype html><iframe id=child></iframe><div id=host></div>",
    );
    vm.eval(
        r#"
        let traps = 0;
        const frameWindow = document.querySelector('#child').contentWindow;
        const host = document.querySelector('#host');
        const root = host.attachShadow({mode: 'closed'});
        const inner = root.appendChild(document.createElement('span'));
        const targets = [window, frameWindow, inner];
        const proxies = targets.map(target => new Proxy(target, {
            get() {traps++; throw Error('get trap');},
            getPrototypeOf() {traps++; throw Error('prototype trap');},
            getOwnPropertyDescriptor() {traps++; throw Error('descriptor trap');}
        }));
        const assert = (ok, label) => {if (!ok) throw Error(label);};
        const {addEventListener: add, removeEventListener: remove, dispatchEvent: dispatch} = EventTarget.prototype;
        targets.forEach((target, index) => {
            let calls = 0;
            function listener(event) {
                assert(this === target && event.target === target && event.currentTarget === target,
                    'handle identity ' + index);
                calls++;
            }
            for (const [fn, args] of [[add, ['identity-probe', listener]],
                                      [remove, ['identity-probe', listener]],
                                      [dispatch, [new Event('identity-probe')]]]) {
                let error;
                try {fn.call(proxies[index], ...args);} catch (caught) {error = caught;}
                assert(error instanceof TypeError, 'proxy receiver ' + index);
            }
            add.call(target, 'identity-probe', listener);
            target.addEventListener('identity-probe', listener);
            dispatch.call(target, new Event('identity-probe'));
            assert(calls === 1, 'shared native registry ' + index);
            remove.call(target, 'identity-probe', listener);
            dispatch.call(target, new Event('identity-probe'));
            assert(calls === 1, 'remove from native registry ' + index);
        });
        const observed = [];
        const object = {handleEvent(event) {
            observed.push(this === object && event.target === host && event.currentTarget === document &&
                event.composedPath()[0] === host);
        }};
        document.addEventListener('retarget-probe', object, {once: true});
        dispatch.call(inner, new Event('retarget-probe', {bubbles: true, composed: true}));
        assert(observed.length === 1 && observed[0], 'Shadow DOM and handleEvent identity');
        assert(traps === 0, 'native identity resolution must not invoke traps');
    "#,
    )
    .expect("borrowed dispatch should preserve handle identity and DOM retargeting");
}

#[test]
fn listener_abort_removes_only_the_exact_event_type() {
    let mut vm = new_parsed_test_vm(
        "https://listener-abort-removes-only-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const target of [new EventTarget(), document.createElement('div')]) {
    for (const [a, b] of [['load', 'LOAD'], ['value\0', 'value'], ['é', 'e\u0301'], ['test'.repeat(40), 'test'.repeat(39)], ['𐀀', 'å'.repeat(40)]]) {
      const seen = [];
      const signal = new AbortController();
      const listener = e => seen.push(e.type);
      target.addEventListener(a, listener, {signal: signal.signal});
      target.addEventListener(b, listener, {once: true});
      signal.abort();
      for (const name of [a, b, b]) target.dispatchEvent(new Event(name));
      if (seen.length !== 1 || seen[0] !== b) return JSON.stringify(seen);
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("abort only the listener matching the exact event type");
    assert_eq!(result, "ok");
}

#[test]
fn listener_registry_keeps_exact_dom_strings_through_options_conversion() {
    let mut vm = new_storage_test_vm("https://listener-string.test/");
    vm.eval(
        r#"
        (() => {
            const receiver = new EventTarget();
            const hits = [];
            const record = e => hits.push(e.type);
            const label = '\ud800';
            const replacement = '\ufffd';
            let conversions = 0;
            const key = {toString() { conversions++; return label; }};
            receiver.addEventListener(key, record, { get capture() {
                receiver.addEventListener(replacement, record);
                return false;
            }});
            receiver.dispatchEvent(new Event(label));
            receiver.removeEventListener(key, record);
            receiver.dispatchEvent(new Event(label));
            receiver.dispatchEvent(new Event(replacement));
            if (conversions !== 2 || hits.length !== 2 ||
                hits[0] !== label || hits[1] !== replacement)
                throw new Error('listener keys lost their DOMString identity');
        })()
    "#,
    )
    .unwrap();
}

#[test]
fn once_listener_is_removed_before_reentrant_handle_event_lookup() {
    let mut vm = new_parsed_test_vm(
        "https://once-before-handler-lookup.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = new EventTarget();
  const outer = new Event('tick');
  const log = [];
  const listener = {
    get handleEvent() {
      log.push('lookup');
      if (log.length === 1) target.dispatchEvent(new Event('tick'));
      return function(event) {
        log.push(this === listener, event === outer, event.currentTarget === target);
      };
    },
  };
  target.addEventListener('tick', listener, { once: true });
  target.dispatchEvent(outer);
  target.dispatchEvent(new Event('tick'));
  return log.join();
})()
"#,
        )
        .expect("remove a once listener before resolving handleEvent");
    assert_eq!(result, "lookup,true,true,true");
}

#[test]
fn script_dispatch_projects_empty_and_listening_targets_in_the_event_realm() {
    let mut vm = new_storage_html_test_vm("https://script-event-projection.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            const dispatch = child.EventTarget.prototype.dispatchEvent;
            const add = EventTarget.prototype.addEventListener;
            const {get: targetOf} = Object.getOwnPropertyDescriptor(Event.prototype, 'target');
            const local = new EventTarget(), foreign = new child.EventTarget();
            const empty = new Event('test', {cancelable: true});
            for (const receiver of [local, foreign]) {
                Object.setPrototypeOf(receiver, null);
                if (!dispatch.call(receiver, empty) || targetOf.call(empty) !== receiver ||
                    empty.currentTarget !== null || empty.eventPhase !== 0 ||
                    empty.composedPath().length !== 0) return 'empty';
                let calls = 0;
                add.call(receiver, 'test', function (event) {
                    if (this === receiver && event.currentTarget === receiver &&
                        targetOf.call(event) === receiver && event.composedPath()[0] === receiver)
                        ++calls;
                });
                for (const event of [new child.Event('test'), new Event('test')]) {
                    Object.defineProperty(event, 'target', {get() { throw Error('shadow'); }});
                    if (!dispatch.call(receiver, event) || targetOf.call(event) !== receiver ||
                        event.currentTarget !== null || event.eventPhase !== 0) return 'after';
                }
                if (calls !== 2) return 'listener ' + calls;
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn nested_dispatch_resolves_handle_event_and_skips_replaced_listener_entries() {
    let mut vm = new_storage_html_test_vm("https://nested-listener-mutation.test/");
    let result = vm.eval(r##"
        (() => {
            for (const target of [new EventTarget(), document.createElement('span'), new FileReader()]) {
                const log = [];
                let depth = 0;
                const tail = () => log.push('tail' + depth);
                const listener = {
                    get handleEvent() {
                        const id = depth;
                        log.push('get' + id);
                        return function(event) {
                            if (this !== listener || event.currentTarget !== target) log.push('wrong');
                            log.push('call' + id);
                            if (depth) return;
                            target.removeEventListener('tick', tail);
                            target.addEventListener('tick', tail);
                            depth++;
                            target.dispatchEvent(new Event('tick'));
                            depth--;
                        };
                    }
                };
                target.addEventListener('tick', listener);
                target.addEventListener('tick', tail);
                if (log.length) return 'eager lookup';
                target.dispatchEvent(new Event('tick'));
                if (log.join() !== 'get0,call0,get1,call1,tail1') return target.constructor.name + log;
                target.removeEventListener('tick', listener);
                target.dispatchEvent(new Event('tick'));
                if (log.join() !== 'get0,call0,get1,call1,tail1,tail0') return 'removed listener invoked';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn simple_event_target_ancestors_resolve_listener_and_dispatch_identities_separately() {
    let mut vm = new_storage_html_test_vm("https://event-target-ancestor-identity.test/");
    vm.eval(
        r#"
        globalThis.leafOwner = new EventTarget();
        globalThis.parentOwner = new EventTarget();
        globalThis.leafTarget = new EventTarget();
        globalThis.parentTarget = new EventTarget();
        globalThis.chainEvent = new Event('probe', {bubbles: true, cancelable: true});
        globalThis.facts = [];
        const observe = (label, receiver, current, phase, event) => facts.push([
            label, receiver === current, event.target === leafTarget,
            event.currentTarget === current, event.eventPhase === phase,
            event.composedPath().length === 2 && event.composedPath()[0] === leafTarget &&
                event.composedPath()[1] === parentTarget
        ]);
        parentOwner.addEventListener('probe', function(event) {
            observe('capture', this, parentTarget, 1, event);
        }, {capture: true, once: true});
        leafOwner.addEventListener('probe', function(event) {
            observe('target', this, leafTarget, 2, event);
        });
        const object = {handleEvent(event) {
            observe(this === object ? 'object' : 'wrong-this', event.currentTarget, parentTarget, 3, event);
            event.preventDefault();
        }};
        parentOwner.addEventListener('probe', object);
        leafTarget.addEventListener('probe', () => {throw Error('wrong listener registry');});
        parentTarget.addEventListener('probe', () => {throw Error('wrong ancestor registry');});
        Object.setPrototypeOf(leafOwner, null);
        true;
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let object = |name| {
            let value = global
                .get(scope, crate::util::v8str(scope, name).into())
                .unwrap();
            v8::Local::<v8::Object>::try_from(value).unwrap()
        };
        let leaf = object("leafOwner");
        let parent = object("parentOwner");
        let leaf_target = object("leafTarget");
        let parent_target = object("parentTarget");
        let event = object("chainEvent");
        crate::context_bootstrap::bind_dispatch_target(scope, leaf, leaf_target);
        crate::context_bootstrap::bind_dispatch_target(scope, parent, parent_target);
        let result = crate::context_bootstrap::dispatch_simple_event_target_event_with_ancestors(
            scope,
            leaf,
            "probe",
            event,
            &[parent],
        );
        assert!(result.dispatched && !result.uncanceled && !result.did_listeners_throw);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(facts)").unwrap(),
        r#"[["capture",true,true,true,true,true],["target",true,true,true,true,true],["object",true,true,true,true,true]]"#
    );
    assert_eq!(
        vm.eval("String(chainEvent.target === leafTarget && chainEvent.currentTarget === null && chainEvent.eventPhase === 0 && chainEvent.composedPath().length === 0)").unwrap(),
        "true"
    );
}

#[test]
fn object_local_listener_identity_uses_all_domstring_code_units() {
    let mut vm = new_storage_html_test_vm("https://event-target-utf16.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const target = new EventTarget();
            const [high, other, low, replacement] = ['\ud800', '\ud801', '\udc00', '\ufffd'];
            const log = [];
            const record = event => log.push(event.type.charCodeAt(0));
            const controller = new AbortController();
            target.addEventListener(high, record, {signal: controller.signal});
            target.addEventListener(other, record);
            target.addEventListener(low, record, {once: true});
            target.addEventListener(replacement, record);
            target.removeEventListener(other, record);
            controller.abort();
            for (const name of [high, other, low, low, replacement])
                target.dispatchEvent(new Event(name));
            if (log.join() !== '56320,65533') return log.join();
            log.length = 0;
            const nested = () => {
                log.push('once');
                target.dispatchEvent(new Event(high));
                target.dispatchEvent(new Event(replacement));
            };
            target.addEventListener(high, nested, {once:true});
            target.addEventListener(high, nested);
            target.dispatchEvent(new Event(high));
            return log.join() === 'once,65533' ? 'ok' : log.join();
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn event_listener_types_preserve_utf16_identity_on_native_event_targets() {
    let mut vm = new_storage_html_test_vm("https://event-listener-type.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>';")
        .unwrap();
    assert_eq!(
        vm.eval(include_str!("native_listener_types.js")).unwrap(),
        "true"
    );
}

#[test]
fn exact_listener_names_survive_reentrant_capture_and_adoption() {
    let mut vm = new_storage_html_test_vm("https://listener-name-adoption.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>';")
        .unwrap();
    let result = vm.eval(r##"
        (() => {
            const {addEventListener: add, removeEventListener: remove} = EventTarget.prototype;
            const child = document.querySelector('#child').contentWindow;
            const container = document.body.appendChild(document.createElement('div'));
            const target = container.appendChild(document.createElement('span'));
            const high = 'event\ud800\0type', other = 'event\ufffd\0type';
            const events = [];
            const record = event => events.push(event.eventPhase + (event.type === high ? 'h' : 'r'));
            const controller = new AbortController();
            const key = {toString() { events.push('key'); return high; }};
            add.call(container, key, record, {
                get capture() {
                    events.push('capture');
                    add.call(container, other, record, true);
                    return true;
                },
                signal: controller.signal,
            });
            add.call(container, high, record, {once: true});
            add.call(container, other, record);
            const emit = type => target.dispatchEvent(new child.Event(type, {bubbles: true}));
            emit(high);
            remove.call(container, key, record);
            emit(other);
            child.document.adoptNode(container);
            emit(high);
            controller.abort();
            emit(high);
            emit(other);
            remove.call(container, other, record, true);
            emit(other);
            return events.join();
        })()
    "##).unwrap();
    assert_eq!(result, "key,capture,1h,3h,key,1r,3r,1h,1r,3r,3r");
}

#[test]
fn borrowed_listener_methods_preserve_domstring_identity_across_native_wrappers() {
    let mut vm = new_storage_html_test_vm("https://event-listener-cross-realm-keys.test/");
    let result = vm.eval(r##"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            const channel = new MessageChannel();
            try {
                for (const target of [channel.port1, new XMLHttpRequest().upload,
                                      new FileReader(), new AbortController().signal]) {
                    const {addEventListener:add,removeEventListener:remove} = child.EventTarget.prototype;
                    const signal = new AbortController();
                    const type = 'a\ud800\u0000b', other = 'a\ufffd\u0000b';
                    let conversions = 0;
                    const key = {toString() { ++conversions; return type; }};
                    const log = [];
                    function record(e) { log.push([this === target, e.currentTarget === target, e.type === type].join()); }
                    add.call(target,key,record,{signal:signal.signal});
                    add.call(target,other,record,{once:true});
                    remove.call(target,other,record,true);
                    target.dispatchEvent(new child.Event(type));
                    signal.abort();
                    target.dispatchEvent(new Event(type));
                    target.dispatchEvent(new child.Event(other));
                    target.dispatchEvent(new Event(other));
                    remove.call(target,key,record);
                    if (conversions !== 2 || log.join('|') !== 'true,true,true|true,true,false')
                        return target.constructor.name + ' ' + conversions + ' ' + log;
                }
            } finally {
                channel.port1.close();
                channel.port2.close();
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dom_event_worlds_use_native_slots_and_reuse_retained_views_on_redispatch() {
    let mut vm = new_storage_html_test_vm("https://event-worlds.test/");
    vm.eval(r#"
        document.body.innerHTML = '<button id=target></button>';
        globalThis.target = document.getElementById('target');
        globalThis.original = new UIEvent('probe', {view: window, detail: 3, cancelable: true});
        globalThis.reads = 0;
        for (const name of ['view', 'target', 'currentTarget', 'type', 'detail'])
            Object.defineProperty(original, name, {get() { reads++; throw new Error('author shadow'); }});
        globalThis.pageFacts = [];
        target.addEventListener('reused', event => {
            pageFacts.push(event === original,
                Object.getOwnPropertyDescriptor(Event.prototype, 'type').get.call(event) === 'reused');
            event.preventDefault();
        });
        'ready'
    "#).unwrap();
    let isolated = vm.create_isolated_world("dom-native-slots", false).unwrap();
    vm.eval_in_isolated_context(
        isolated,
        r#"
        globalThis.target = document.getElementById('target');
        globalThis.retained = null;
        globalThis.facts = [];
        const NativeUIEvent = UIEvent;
        target.addEventListener('probe', event => {
            retained = event;
            facts.push(event instanceof NativeUIEvent, event.view === window, event.detail === 3,
                event.target === target, event.currentTarget === target, event.type === 'probe');
        });
        // Rewrapping uses the intrinsic interface, even if authors replace a global constructor.
        globalThis.UIEvent = function() { throw new Error('author constructor'); };
        'ready'
    "#,
    )
    .unwrap();
    vm.eval("target.dispatchEvent(original); 'dispatched'")
        .unwrap();
    assert_eq!(vm.eval_in_isolated_context(isolated, r#"
        retained.initUIEvent('reused', false, true, window, 9);
        target.addEventListener('reused', event => facts.push(event === retained, event.defaultPrevented));
        facts.push(target.dispatchEvent(retained), retained.defaultPrevented,
            retained.currentTarget === null, retained.view === window, retained.detail === 9);
        JSON.stringify(facts)
    "#).unwrap(), "[true,true,true,true,true,true,true,true,false,true,true,true,true]");
    assert_eq!(
        vm.eval("JSON.stringify([reads, pageFacts, original.defaultPrevented])")
            .unwrap(),
        "[0,[true,true],true]"
    );
}

#[test]
fn dom_event_worlds_do_not_root_unobserved_foreign_event_wrappers() {
    let mut vm = new_storage_html_test_vm("https://event-worlds.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<button id=target></button>';
        globalThis.keptEvent = new CustomEvent('probe', {detail: {value: 7}});
        'ready'
    "#,
    )
    .unwrap();
    let isolated = vm.create_isolated_world("dom-event-gc", false).unwrap();
    vm.eval_in_isolated_context(isolated, "document.getElementById('target').addEventListener('probe', event => { globalThis.view = event; }, {once: true}); 'ready'")
        .unwrap();
    vm.eval("document.getElementById('target').dispatchEvent(keptEvent); 'dispatched'")
        .unwrap();
    let context_ptr = &vm
        .page_isolated_world_contexts
        .context(isolated)
        .unwrap()
        .context as *const _;
    let view = vm
        .with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
            let global = scope.get_current_context().global(scope);
            let value = global
                .get(scope, crate::util::v8str(scope, "view").into())
                .unwrap();
            Ok(v8::Weak::new(
                scope,
                v8::Local::<v8::Object>::try_from(value).unwrap(),
            ))
        })
        .unwrap();
    vm.eval_in_isolated_context(isolated, "view = null; 'released'")
        .unwrap();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(|isolate| {
            isolate.low_memory_notification();
            Ok(())
        })
        .unwrap();
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        assert!(
            view.to_local(scope).is_none(),
            "a retained original event must not root its foreign wrapper"
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("String(keptEvent.detail.value)").unwrap(), "7");
}
