use super::*;

#[test]
fn encrypted_media_events_preserve_payload_identity_and_webidl_conversion_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://encrypted-media-events.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("encrypted_media_events.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "628");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn value_event_payload_getters_accept_real_events_without_author_traps() {
    let mut vm = new_storage_page_task_executor_test_vm("https://value-event-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        globalThis.buffer = new childWindow.ArrayBuffer(3);
        globalThis.dataBlob = new childWindow.Blob(['payload']);
        globalThis.encrypted = new childWindow.MediaEncryptedEvent('encrypted', {initData: buffer, initDataType: 'cenc'});
        globalThis.message = new childWindow.MediaKeyMessageEvent('message', {message: buffer, messageType: 'license-renewal'});
        globalThis.animation = new childWindow.AnimationEvent('animation', {animationName: '\ud800'});
        globalThis.blob = new childWindow.BlobEvent('blob', {data: dataBlob});
        "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for name in ["encrypted", "message", "animation", "blob"] {
            let key = crate::util::v8str(scope, name);
            let event = global.get(scope, key.into()).unwrap();
            let event = v8::Local::<v8::Object>::try_from(event).unwrap();
            assert!(crate::web_api_interfaces::Event::is_instance(scope, event));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const payloads = [
                ['MediaEncryptedEvent', encrypted, [['initData', buffer], ['initDataType', 'cenc']]],
                ['MediaKeyMessageEvent', message, [['message', buffer], ['messageType', 'license-renewal']]],
                ['AnimationEvent', animation, [['animationName', '\ud800']]],
                ['BlobEvent', blob, [['data', dataBlob]]],
            ];
            for (const realm of [window, childWindow]) {
                for (const [name, event, members] of payloads) {
                    let traps = 0;
                    const author = new Proxy(event, {
                        get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
                    });
                    const revoked = Proxy.revocable(event, {}); revoked.revoke();
                    for (const [member, expected] of members) {
                        const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, member).get;
                        if (getter.call(event) !== expected) throw Error('borrowed event payload: ' + member);
                        for (const receiver of [author, revoked.proxy, Object.create(event)]) {
                            let error;
                            try {getter.call(receiver);} catch (caught) {error = caught;}
                            if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype || traps !== 0) {
                                throw Error('author proxy accepted: ' + member);
                            }
                        }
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
