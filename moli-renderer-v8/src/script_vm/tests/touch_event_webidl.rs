use super::*;

#[test]
fn native_touch_events_preserve_coordinates_identity_and_ignore_public_constructors() {
    let mut vm = new_storage_html_test_vm("https://native-touch-factory.test/");
    vm.eval(
        r#"
        globalThis.__nativeTouchTarget = document.body;
        globalThis.__nativeTouchConstructors = [Touch, TouchList, TouchEvent];
        globalThis.__nativeTouchConstructorReads = 0;
        for (const name of ['Touch', 'TouchList', 'TouchEvent']) {
            Object.defineProperty(globalThis, name, {configurable: true, get() {
                __nativeTouchConstructorReads++;
                throw new Error('public touch constructor must not run');
            }});
        }
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "__nativeTouchTarget");
        let target =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let point = crate::native_bridge::element::TouchEventPoint {
            identifier: 7,
            coordinates: crate::native_bridge::element::InputEventCoordinates::from_root(
                17.25, 29.5,
            ),
            page: (17.25, 29.5),
            target,
            is_target_touch: true,
        };
        let event = crate::native_bridge::element::construct_touch_event_with_points(
            scope,
            "touchstart",
            &[point],
            &[point],
        )
        .expect("native touch input must bypass public constructors");
        let key = crate::util::v8str(scope, "__nativeTouchFactoryEvent");
        assert_eq!(
            global.create_data_property(scope, key.into(), event.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const event = __nativeTouchFactoryEvent;
        const touch = event.touches[0];
        const [TouchClass, ListClass, EventClass] = __nativeTouchConstructors;
        return JSON.stringify({
            type: event.type, trusted: event.isTrusted,
            flags: [event.bubbles, event.cancelable, event.composed],
            brands: [event instanceof EventClass, event.touches instanceof ListClass, touch instanceof TouchClass],
            lengths: [event.touches.length, event.targetTouches.length, event.changedTouches.length],
            identity: touch === event.targetTouches[0] && touch === event.touches.item(0),
            target: touch.target === __nativeTouchTarget,
            coordinates: [touch.screenX, touch.screenY, touch.clientX, touch.clientY, touch.pageX, touch.pageY],
            constructorReads: __nativeTouchConstructorReads
        });
    })()"#).unwrap(), r#"{"type":"touchstart","trusted":true,"flags":[true,true,true],"brands":[true,true,true],"lengths":[1,1,1],"identity":true,"target":true,"coordinates":[17.25,29.5,17.25,29.5,17.25,29.5],"constructorReads":0}"#);
}

#[test]
fn touch_events_use_typed_dictionaries_native_sequences_and_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://touch-event-webidl.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    vm.eval(include_str!("touch_event_webidl.js")).unwrap();
    assert_eq!(
        vm.eval("__touchEventWebIdlResults.complete").unwrap(),
        "true"
    );
    assert_eq!(vm.eval("__touchEventWebIdlResults.total").unwrap(), "1046");
    assert_eq!(
        vm.eval("JSON.stringify(__touchEventWebIdlResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn touch_members_preserve_cross_realm_identity_without_public_prototypes() {
    let mut vm = new_storage_html_test_vm("https://touch-native.test/");
    let result = vm
        .eval(
            r#"(() => {
                const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
                const touch = new Touch({identifier: 7, target: document, clientX: 2.5});
                const event = new TouchEvent('touchstart', {
                    touches: [touch], altKey: true, modifierAltGraph: true
                });
                const list = event.touches;
                const select = document.implementation.createHTMLDocument('').createElement('select');
                for (const value of [touch, event, list, select]) Object.setPrototypeOf(value, null);
                for (const realm of [window, child]) {
                    for (const [name, receiver, key, expected] of [
                        ['Touch', touch, 'clientX', 2.5], ['TouchEvent', event, 'touches', list],
                        ['TouchEvent', event, 'altKey', true], ['TouchList', list, 'length', 1]
                    ]) {
                        const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, key).get;
                        if (getter.call(receiver) !== expected) throw Error(key);
                        let traps = 0;
                        const author = new Proxy(receiver, {get() { traps++; }, getPrototypeOf() { traps++; }});
                        const revoked = Proxy.revocable(receiver, {});
                        revoked.revoke();
                        for (const fake of [author, revoked.proxy, Object.create(receiver)]) {
                            let error;
                            try { getter.call(fake); } catch (e) { error = e; }
                            if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || traps)
                                throw Error('author receiver');
                        }
                    }
                    if (realm.TouchList.prototype.item.call(list, 0) !== touch ||
                        !realm.TouchEvent.prototype.getModifierState.call(event, 'AltGraph'))
                        throw Error('borrowed method');
                    const copied = new realm.TouchEvent('copy', {touches: [touch]});
                    if (copied.touches[0] !== touch || copied.touches.item(0) !== touch) throw Error('sequence');
                    const target = new realm.Touch({identifier: 1, target: select});
                    if (target.target !== select) throw Error('event target');
                }
                return true;
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}
