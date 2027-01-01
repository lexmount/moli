use super::*;

#[test]
fn event_trust_getters_belong_to_the_concrete_interface_and_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://event-trust.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
              const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
              class Derived extends ProgressEvent {}
              const getters = [];
              for (const item of [
                new Event('a'), document.createEvent('Event'), new ProgressEvent('b'),
                new Derived('c'), new other.Event('d'), new MouseEvent('e')
              ]) {
                const d = Object.getOwnPropertyDescriptor(item, 'isTrusted');
                if (!d || d.configurable || !d.enumerable || d.set) return 'descriptor';
                if (d.get.name !== 'get isTrusted' || d.get.length !== 0) return 'name or length';
                try { Reflect.construct(Object, [], d.get); return 'constructor'; }
                catch (e) { if (!(e instanceof TypeError)) return 'wrong error'; }
                if (Reflect.set(item, 'isTrusted', true) || Reflect.deleteProperty(item, 'isTrusted'))
                  return 'mutable';
                getters.push(d.get);
                if (getters[0].call(item) !== false) return 'borrowed getter';
              }
              return getters.map(get => getters.indexOf(get)).join(',');
            })()"#,
        ).unwrap(),
        "0,0,2,2,4,5"
    );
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
            let native = moli_webapi_declare::web_api_object(scope);
            descriptor.initialize(scope, native).unwrap();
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
fn progress_event_wrappers_only_define_the_unforgeable_trusted_attribute() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"
        (() => {
            class Child extends ProgressEvent {}
            for (const Constructor of [ProgressEvent, Child]) {
                const e = new Constructor('progress', {loaded: 3, total: 5, lengthComputable: true});
                if (Object.getOwnPropertyNames(e).join() !== 'isTrusted') return 'own names';
                const d = Object.getOwnPropertyDescriptor(e, 'isTrusted');
                if (!d.enumerable || d.configurable || d.set || d.get.call(e)) return 'trust';
                if (!(e instanceof Constructor) || !e.lengthComputable || e.total !== 5) return 'payload';
                const read = Object.getOwnPropertyDescriptor(ProgressEvent.prototype, 'loaded').get;
                Object.defineProperty(e, 'loaded', {value: 27});
                Object.setPrototypeOf(e, null);
                if (read.call(e) !== 3 || e.loaded !== 27 || e.isTrusted) return 'shadow';
            }
            return 'ok';
        })()
    "#).expect("ProgressEvent wrapper descriptors");
    assert_eq!(result, "ok");
}

#[test]
fn progress_event_initializes_inherited_fields_and_preserves_its_payload_on_reinit() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"
        (() => {
            const event = new ProgressEvent("first", {
                bubbles: true, cancelable: true, composed: true,
                lengthComputable: true, loaded: 1, total: 3
            });
            if (!event.bubbles || !event.composed || !event.cancelable || event.isTrusted) return "init";
            if (event.target !== null || event.currentTarget !== null || event.eventPhase !== 0) return "dispatch";
            const stamp = event.timeStamp;
            event.preventDefault();
            if (!event.defaultPrevented) return "cancel";
            event.initEvent("next", false, false);
            if (event.type !== "next" || event.bubbles || event.cancelable || event.defaultPrevented) return "reset";
            if (event.timeStamp !== stamp || !event.composed || event.isTrusted) return "inherited";
            return event.lengthComputable && event.loaded === 1 && event.total === 3 ? "ok" : "payload";
        })()
    "#).expect("reinitialize a ProgressEvent");
    assert_eq!(result, "ok");
}

#[test]
fn progress_event_state_is_fresh_during_another_dispatch() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"
        (() => {
            const target = new EventTarget();
            const first = new ProgressEvent("progress", {
                lengthComputable: true, loaded: 5, total: 9,
                bubbles: true, composed: true, cancelable: true
            });
            let second;
            let count = 0;
            target.addEventListener("progress", event => {
                if (event === first) {
                    event.preventDefault();
                    event.stopImmediatePropagation();
                    second = new ProgressEvent("progress");
                } else if (event === second) {
                    ++count;
                }
            });
            if (target.dispatchEvent(first) || !first.defaultPrevented || !second) return "first";
            if (second.target !== null || second.srcElement !== null || second.currentTarget !== null ||
                second.eventPhase !== 0 || second.composedPath().length) return "path";
            if (second.bubbles || second.composed || second.cancelable || second.defaultPrevented ||
                second.isTrusted || second.lengthComputable || second.loaded || second.total) return "defaults";
            if (!target.dispatchEvent(second) || count !== 1) return "propagation";
            if (!first.bubbles || !first.composed || !first.cancelable || first.target !== target ||
                first.loaded !== 5 || first.total !== 9) return "overwritten";
            return "ok";
        })()
    "#).expect("allocate a ProgressEvent during dispatch");
    assert_eq!(result, "ok");
}
