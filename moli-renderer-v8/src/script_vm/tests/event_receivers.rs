use super::*;

#[test]
fn borrowed_event_target_dispatch_uses_indexed_db_state_only_on_real_event_targets() {
    let mut vm = new_storage_page_task_executor_test_vm("https://idb-events.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(
        r#"(() => {
      const child = document.querySelector('iframe').contentWindow;
      const assert = (ok, message) => { if (!ok) throw Error(message); };
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {addEventListener: add, removeEventListener: remove, dispatchEvent: dispatch} =
            realm.EventTarget.prototype;
        const request = other.indexedDB.open('borrowed');
        Object.setPrototypeOf(request, null);
        let calls = 0;
        function record(event) {
          assert(this === request && event.target === request, 'request identity');
          ++calls;
        }
        add.call(request, 'probe', record);
        dispatch.call(request, new other.Event('probe'));
        remove.call(request, 'probe', record);
        dispatch.call(request, new other.Event('probe'));
        assert(calls === 1, 'borrowed request dispatch');
        for (const receiver of [other.indexedDB, Object.create(request), new Proxy(request, {})]) {
          let error;
          try { dispatch.call(receiver, new other.Event('probe')); } catch (e) { error = e; }
          assert(error instanceof realm.TypeError, 'invalid IndexedDB receiver');
        }
      }
    })()"#,
    )
    .unwrap();
}

#[test]
fn node_listeners_resolve_the_live_target_after_options_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://node-listeners.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(
        r#"(() => {
      const child = document.querySelector('iframe').contentWindow;
      const assert = (ok, message) => { if (!ok) throw Error(message); };
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const doc = other.document;
        const target = doc.createElement('div');
        const otherDoc = doc.implementation.createHTMLDocument('second');
        const {addEventListener: add, removeEventListener: remove, dispatchEvent: dispatch} =
            realm.EventTarget.prototype;
        let calls = 0;
        function record(e) {
          assert(this === target && e.target === target, 'adopted target');
          ++calls;
        }
        add.call(target, 'check', record, {
          get capture() { otherDoc.adoptNode(target); return false; }
        });
        assert(target.ownerDocument === otherDoc, 'add conversion');
        dispatch.call(target, new other.Event('check'));
        remove.call(target, 'check', record, {
          get capture() { doc.adoptNode(target); return false; }
        });
        assert(target.ownerDocument === doc, 'remove conversion');
        dispatch.call(target, new other.Event('check'));
        assert(calls === 1, 'listener on live target');
      }
    })()"#,
    )
    .unwrap();
}

#[test]
fn derived_event_dictionaries_convert_ancestors_before_own_members() {
    let mut vm = new_storage_page_task_executor_test_vm("https://event-dictionary-order.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const base = ['bubbles', 'cancelable', 'composed'];
                const cases = [
                    // Level 2 partial dictionaries add the nullable animation member.
                    ['AnimationEvent', ['animation', 'animationName', 'elapsedTime', 'pseudoElement']],
                    ['TransitionEvent', ['animation', 'elapsedTime', 'propertyName', 'pseudoElement']],
                    ['WebGLContextEvent', ['statusMessage']],
                    ['BlobEvent', ['data', 'timecode']],
                    ['MessageEvent', ['data', 'lastEventId', 'origin', 'ports', 'source']],
                    ['StorageEvent', ['key', 'newValue', 'oldValue', 'storageArea', 'url']],
                    ['ErrorEvent', ['colno', 'error', 'filename', 'lineno', 'message']],
                    ['DeviceOrientationEvent', ['absolute', 'alpha', 'beta', 'gamma']],
                    ['DeviceMotionEvent', ['acceleration', 'accelerationIncludingGravity', 'interval', 'rotationRate']],
                    ['MediaQueryListEvent', ['matches', 'media']],
                    ['IDBVersionChangeEvent', ['newVersion', 'oldVersion']],
                    ['SecurityPolicyViolationEvent', ['blockedURI', 'columnNumber', 'disposition', 'documentURI', 'effectiveDirective', 'lineNumber', 'originalPolicy', 'referrer', 'sample', 'sourceFile', 'statusCode', 'violatedDirective']],
                ];
                for (const realm of [window, document.querySelector('iframe').contentWindow]) {
                    for (const [name, own] of cases) {
                        const trace = [], expected = [...base, ...own];
                        const init = new Proxy({}, {get(_, key) {
                            trace.push(key);
                            if (base.includes(key)) return true;
                            if (name === 'BlobEvent' && key === 'data') return new realm.Blob([]);
                            return undefined;
                        }});
                        const event = new realm[name]('order', init);
                        if (trace.join() !== expected.join() || !event.bubbles ||
                            !event.cancelable || !event.composed)
                            throw Error(name + ' conversion order: ' + trace);
                        if ((name === 'AnimationEvent' || name === 'TransitionEvent') &&
                            event.animation !== null)
                            throw Error(name + ' nullable animation default');
                        for (const member of base) {
                            const sentinel = {}, before = [];
                            const failing = new Proxy({}, {get(_, key) {
                                before.push(key);
                                if (key === member) throw sentinel;
                                return false;
                            }});
                            let error;
                            try {new realm[name]('order', failing);} catch (caught) {error = caught;}
                            if (error !== sentinel || before.join() !==
                                base.slice(0, base.indexOf(member) + 1).join())
                                throw Error(name + ' ancestor exception: ' + before);
                        }
                        for (const member of own) {
                            const sentinel = {}, before = [];
                            const failing = new Proxy({}, {get(_, key) {
                                before.push(key);
                                if (key === member) throw sentinel;
                                if (name === 'BlobEvent' && key === 'data') return new realm.Blob([]);
                                return undefined;
                            }});
                            let error;
                            try {new realm[name]('order', failing);} catch (caught) {error = caught;}
                            if (error !== sentinel || before.join() !==
                                expected.slice(0, base.length + own.indexOf(member) + 1).join())
                                throw Error(name + ' own member exception: ' + before);
                        }
                    }
                }
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn event_bindings_validate_native_receivers_before_conversion_in_the_callee_realm() {
    let mut vm = new_parsed_test_vm(
        "https://event-receivers.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    vm.eval(include_str!("event_receivers.js")).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(globalThis.__eventReceiverFailures)")
            .unwrap(),
        "[]"
    );
}

#[test]
fn css_event_animation_members_preserve_native_identity_and_reject_forged_brands() {
    let mut vm = new_storage_html_test_vm("https://animation-event-members.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for (name, descriptor) in [
            (
                "nativeAnimation",
                crate::web_api_interfaces::CSSAnimation::DESCRIPTOR,
            ),
            (
                "nativeTransition",
                crate::web_api_interfaces::CSSTransition::DESCRIPTOR,
            ),
        ] {
            let native = descriptor.new_instance(scope).unwrap();
            let key = crate::util::v8str(scope, name);
            assert_eq!(global.set(scope, key.into(), native.into()), Some(true));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const child = document.querySelector('iframe').contentWindow;
        for (const realm of [window, child]) {
            for (const [name, native, wrong] of [
                ['AnimationEvent', nativeAnimation, nativeTransition],
                ['TransitionEvent', nativeTransition, nativeAnimation]
            ]) {
                const Ctor = realm[name];
                for (const animation of [undefined, null]) {
                    if (new Ctor('x', {animation}).animation !== null)
                        throw Error(name + ' nullable default');
                }
                const event = new Ctor('x', {animation:native});
                if (event.animation !== native || event.animation !== event.animation)
                    throw Error(name + ' native identity');
                const descriptor = Object.getOwnPropertyDescriptor(Ctor.prototype, 'animation');
                if (!descriptor.enumerable || !descriptor.configurable || descriptor.set ||
                    Object.hasOwn(event, 'animation')) throw Error(name + ' readonly surface');
                let traps = 0;
                const proxy = new Proxy(native, {get() { traps++; throw Error('trap'); }});
                const forged = Object.create(native);
                for (const animation of [wrong, {}, forged, proxy]) {
                    let converted = 0, error;
                    try { new Ctor('x', {animation, get elapsedTime() { converted++; return 1; }}); }
                    catch (caught) { error = caught; }
                    if (!(error instanceof realm.TypeError) || converted || traps)
                        throw Error(name + ' brand/conversion order');
                }
                let error;
                try { descriptor.get.call({}); } catch (caught) { error = caught; }
                if (!(error instanceof realm.TypeError)) throw Error(name + ' receiver');
            }
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn borrowed_event_fields_follow_the_dispatch_and_wrapper_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://events.test/");
    let result = vm.eval(r#"
        (() => {
            const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
            for (const [realm, owner] of [[window, other], [other, window]]) {
                const target = owner.document.body;
                const event = new owner.CustomEvent('test', {bubbles: true, cancelable: true});
                const get = name => Object.getOwnPropertyDescriptor(realm.Event.prototype, name).get;
                const check = (value, expected) => {
                    for (const [name, result] of Object.entries(expected)) {
                        const read = get(name);
                        if (read.call(value) !== result) throw Error('wrong ' + name);
                        let error;
                        try { read.call(new Proxy(value, {})); } catch (e) { error = e; }
                        if (!(error instanceof realm.TypeError)) throw Error('receiver ' + name);
                    }
                };
                check(event, {type: 'test', bubbles: true, cancelable: true, composed: false,
                              defaultPrevented: false, eventPhase: 0, target: null,
                              srcElement: null, currentTarget: null});
                let observed;
                target.addEventListener('test', e => {
                    e.preventDefault();
                    check(e, {eventPhase: 2, target, srcElement: target, currentTarget: target,
                              defaultPrevented: true});
                    observed = true;
                }, {once: true});
                if (target.dispatchEvent(event) || !observed) throw Error('dispatch');
                Object.setPrototypeOf(event, null);
                check(event, {eventPhase: 0, target, srcElement: target, currentTarget: null,
                              type: 'test', defaultPrevented: true});
            }
            return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn progress_and_version_change_constructors_keep_distinct_dom_string_types() {
    let mut vm = new_storage_html_test_vm("https://event-type-code-units.test/");
    let result = vm.eval(r##"
        (() => {
            const type = 'a\ud800b\udc00';
            for (const Ctor of [ProgressEvent, IDBVersionChangeEvent]) {
                const order = [];
                const event = new Ctor({toString() { order.push('type'); return type; }}, {
                    get loaded() { order.push('init'); return 7; },
                    get oldVersion() { order.push('init'); return 5; }, newVersion: 9
                });
                if (event.type !== type || order.join() !== 'type,init') return Ctor.name + ' type';
                if (Ctor === ProgressEvent && event.loaded !== 7) return 'loaded';
                if (Ctor === IDBVersionChangeEvent && (event.oldVersion !== 5 || event.newVersion !== 9))
                    return 'versions';
                const target = new EventTarget();
                const seen = [];
                target.addEventListener(type, e => seen.push(e.type));
                target.addEventListener('a\ufffdb\ufffd', () => seen.push('replacement'));
                target.dispatchEvent(event);
                if (seen.length !== 1 || seen[0] !== type) return 'listener match';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn borrowed_progress_events_expose_the_original_byte_counts() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const progress = new ProgressEvent('progress',{lengthComputable:true,loaded:123,total:4294967301});
        const empty = new ProgressEvent('progress');
        const progressProto = Object.getPrototypeOf(progress);
        const emptyProto = Object.getPrototypeOf(empty);
        if (!Reflect.get(progressProto, 'lengthComputable', progress) || Reflect.get(progressProto, 'loaded', progress) !== 123 || Reflect.get(progressProto, 'total', progress) !== 4294967301) return 'counters';
        if (Reflect.get(emptyProto, 'lengthComputable', empty) || Reflect.get(emptyProto, 'loaded', empty) !== 0 || Reflect.get(emptyProto, 'total', empty) !== 0) return 'zero';
        const loaded = Object.getOwnPropertyDescriptor(ProgressEvent.prototype,'loaded').get;
        if (loaded.call(progress) !== progress.loaded) return 'borrowed';
        try { loaded.call(new Event('progress')); return 'wrong receiver'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn event_listener_conversion_keeps_the_original_object_through_reentry_and_gc() {
    fn collect_garbage<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        _: v8::FunctionCallbackArguments<'s>,
        _: v8::ReturnValue<'s>,
    ) {
        scope.low_memory_notification();
    }

    let mut vm = new_storage_page_task_executor_test_vm("https://listener-local.test/");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let collect = v8::Function::new(scope, collect_garbage).unwrap();
        let global = scope.get_current_context().global(scope);
        let name = crate::util::v8str(scope, "collect");
        assert_eq!(global.set(scope, name.into(), collect.into()), Some(true));
        Ok(())
    })
    .unwrap();
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(
        r#"(() => {
      const child = document.querySelector('iframe').contentWindow;
      const {addEventListener: add, removeEventListener: remove} = child.EventTarget.prototype;
      for (const target of [document.createElement('div'), new EventTarget()]) {
        const calls = [];
        const listener = new child.Object();
        listener.handleEvent = () => calls.push('old');
        add.call(target, 'probe', listener, {
          get capture() {
            listener.handleEvent = function(e) {
              calls.push(this === listener && e.target === target ? 'original' : 'wrong');
            };
            add.call(target, 'probe', listener);
            collect();
            return false;
          }
        });
        target.dispatchEvent(new Event('probe'));
        remove.call(target, 'probe', listener, {get capture() { collect(); return false; }});
        target.dispatchEvent(new Event('probe'));
        if (calls.join() !== 'original') throw Error('lost listener identity: ' + calls);
        add.call(target, 'probe', {handleEvent() { calls.push('retained'); }}, {once: true});
        collect();
        target.dispatchEvent(new Event('probe'));
        target.dispatchEvent(new Event('probe'));
        if (calls.join() !== 'original,retained') throw Error('lost stored callback: ' + calls);
      }
    })()"#,
    )
    .unwrap();
}

#[test]
fn duplicate_listeners_keep_the_first_registration_after_option_reentry() {
    let mut vm = new_storage_page_task_executor_test_vm("https://listener-realms.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(
        r#"(() => {
          const child = document.querySelector('iframe').contentWindow;
          for (const realm of [window, child]) {
            for (const target of [new EventTarget(), document.createElement('div'), window]) {
              const signal = new AbortController();
              const calls = [];
              const listener = new realm.Object();
              listener.handleEvent = function(event) {
                if (this !== listener || event.currentTarget !== target) throw Error('receiver');
                calls.push(event.type);
              };
              const fire = () => target.dispatchEvent(new Event('test'));
              target.addEventListener('test', listener, {
                get capture() {
                  child.EventTarget.prototype.addEventListener.call(target, 'test', listener);
                  return false;
                },
                once: true,
                signal: signal.signal
              });
              signal.abort();
              fire();
              fire();
              target.removeEventListener('test', listener);
              target.addEventListener('test', listener, {signal: signal.signal});
              fire();
              if (calls.join() !== 'test,test') throw Error('lost original registration');

              // The options on the nested registration win even when the
              // outer call ends after converting its second argument.
              target.addEventListener({
                toString() {
                  target.addEventListener('test', listener, {once: true});
                  return 'test';
                }
              }, listener);
              fire();
              fire();
              if (calls.length !== 3) throw Error('changed the original once flag');
            }
          }
        })()"#,
    )
    .unwrap();
}

#[test]
fn removing_listeners_matches_the_object_even_if_options_revoke_it() {
    let mut vm = new_storage_page_task_executor_test_vm("https://listener-key.test/");
    vm.eval(
        r#"(() => {
          let errors = 0;
          window.addEventListener('error', event => { errors++; event.preventDefault(); });
          for (const target of [new EventTarget(), document.createElement('div')]) {
            let calls = 0;
            for (const original of [() => ++calls, { handleEvent() { calls++; } }]) {
              calls = 0;
              target.addEventListener('probe', original, true);
              const {proxy, revoke} = Proxy.revocable(original, {
                get() { throw Error('read listener property during removal'); }
              });
              target.addEventListener('probe', proxy, true);
              const order = [];
              const type = { toString() { order.push('type'); return 'probe'; } };
              target.removeEventListener(type, proxy, {
                get capture() { order.push('capture'); revoke(); return true; }
              });
              if (order.join() !== 'type,capture') throw Error('conversion order ' + order);
              target.dispatchEvent(new Event('probe'));
              if (calls !== 1 || errors) throw Error('wrong listener removed');
              target.removeEventListener('probe', original, true);
              target.removeEventListener('probe', proxy, true);
              target.dispatchEvent(new Event('probe'));
              if (calls !== 1 || errors) throw Error('listener still registered');
            }
          }
        })()"#,
    )
    .unwrap();
}

#[test]
fn removing_a_listener_keeps_handlers_and_capture_registrations_separate() {
    let mut vm = new_storage_page_task_executor_test_vm("https://listener-removal.test/");
    vm.eval(
        r#"(() => {
          const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
          const remove = child.EventTarget.prototype.removeEventListener;
          for (const target of [document.createElement('div'), document, window, child]) {
            let calls = 0, otherCalls = 0;
            function same(event) {
              if (this === target && event.currentTarget === target) calls++;
            }
            const other = () => otherCalls++;
            function check(expected, others) {
              calls = otherCalls = 0;
              target.dispatchEvent(new Event('click'));
              if (calls !== expected || otherCalls !== others) throw Error('wrong listener removed');
            }

            const controller = new AbortController();
            target.onclick = same;
            target.addEventListener('click', other);
            target.addEventListener('click', same, true);
            target.addEventListener('click', same, {signal: controller.signal});
            remove.call(target, 'click', same);
            check(2, 1);
            controller.abort();
            target.addEventListener('click', same);
            check(3, 1);
            remove.call(target, 'click', same, true);
            check(2, 1);
            remove.call(target, 'click', same);
            remove.call(target, 'click', same);
            check(1, 1);
            target.onclick = null;
            check(0, 1);
            remove.call(target, 'click', other);
            check(0, 0);
          }
        })()"#,
    )
    .unwrap();
}
