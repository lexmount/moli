use super::*;

#[test]
fn websocket_receivers_match_chromium_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://websocket-receivers.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let expression = format!(
        "JSON.stringify(({}).failures)",
        include_str!("../../../../tests/fixtures/websocket-receivers.js")
    );
    assert_eq!(vm.eval(&expression).unwrap(), "[]");
}

#[test]
fn websocket_borrowed_members_update_state_and_handlers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://websocket-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'; globalThis.foreign = document.querySelector('iframe').contentWindow; globalThis.socket = new foreign.WebSocket('wss://example.test/socket');").unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const proto = Object.getPrototypeOf(socket);
        function check(value, message) { if (!value) throw Error(message); }
        for (const realm of [globalThis, foreign]) {
            for (const name of ['url', 'readyState', 'bufferedAmount', 'extensions', 'protocol', 'binaryType']) {
                const getter = Object.getOwnPropertyDescriptor(realm.WebSocket.prototype, name).get;
                check(getter.call(socket) === socket[name], name + '/canonical state');
            }
            check(Reflect.get(proto, 'readyState', socket) === WebSocket.CONNECTING, 'read real native state');
            const setter = Object.getOwnPropertyDescriptor(realm.WebSocket.prototype, 'binaryType').set;
            setter.call(socket, 'arraybuffer');
            check(socket.binaryType === 'arraybuffer', 'native setter updates target');
            socket.binaryType = 'blob';
            check(Reflect.get(proto, 'binaryType', socket) === 'blob', 'native getter observes target updates');
            for (const name of ['onopen', 'onmessage', 'onerror', 'onclose']) {
                const descriptor = Object.getOwnPropertyDescriptor(realm.WebSocket.prototype, name);
                const callback = () => {};
                descriptor.set.call(socket, callback);
                check(socket[name] === callback && descriptor.get.call(socket) === callback, name + '/canonical handler');
                descriptor.set.call(socket, null);
                check(socket[name] === null, name + '/canonical handler removal');
            }
        }
        const calls = [], listener = () => calls.push('listener');
        proto.addEventListener.call(socket, 'message', listener);
        Reflect.set(proto, 'onmessage', function(event) {
            check(this === socket && event.target === socket, 'canonical event target');
            calls.push('handler');
        }, socket);
        check(socket.onmessage === Reflect.get(proto, 'onmessage', socket), 'handler slot is shared');
        socket.addEventListener('message', () => calls.push('tail'));
        socket.dispatchEvent(new MessageEvent('message'));
        check(calls.join() === 'listener,handler,tail', 'shared listener and handler dispatch order');
        Reflect.set(proto, 'onmessage', () => calls.push('replacement'), socket);
        calls.length = 0;
        socket.dispatchEvent(new MessageEvent('message'));
        check(calls.join() === 'listener,replacement,tail', 'replacement preserves order');
        Reflect.set(proto, 'onmessage', null, socket);
        proto.removeEventListener.call(socket, 'message', listener);
        calls.length = 0;
        socket.dispatchEvent(new MessageEvent('message'));
        check(calls.join() === 'tail' && socket.onmessage === null, 'canonical removal');
        let traps = 0, conversions = 0;
        const author = new Proxy(socket, {get() {traps++; throw 42;}});
        const revoked = Proxy.revocable(socket, {}); revoked.revoke();
        const setter = Object.getOwnPropertyDescriptor(WebSocket.prototype, 'binaryType').set;
        for (const receiver of [Object.create(socket), author, revoked.proxy]) {
            let error;
            try { setter.call(receiver, {toString() {conversions++; return 'blob';}}); }
            catch (caught) { error = caught; }
            check(error instanceof TypeError && conversions === 0 && traps === 0, 'author wrappers cannot inherit native identity');
        }
        proto.close.call(socket);
        check(socket.readyState !== WebSocket.CONNECTING && Reflect.get(proto, 'readyState', socket) === socket.readyState, 'close updates canonical state');
        return 'ok';
    })()"#).unwrap(), "ok");
}
