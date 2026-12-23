use super::*;

#[test]
fn registered_drag_items_and_lists_share_the_original_store() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const transfer = new DataTransfer();
        const items = transfer.items;
        const text = items.add('hello', 'text/plain');
        const file = new File(['data'], 'name.txt', {type: 'text/plain'});
        const entry = items.add(file);
        globalThis.itemView = new Proxy(entry, {});
        globalThis.stringView = new Proxy(text, {});
        globalThis.listView = new Proxy(items, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["itemView", "stringView", "listView"]);
    let result = vm.eval(r###"(() => {
        if (listView.length !== 2 || listView.item(1) !== entry) return 'list';
        if (itemView.kind !== 'file' || itemView.type !== 'text/plain' || itemView.getAsFile() !== file)
            return 'file';
        if (stringView.kind !== 'string' || stringView.getAsFile() !== null) return 'string';
        listView.remove(0);
        if (items.length !== 1 || items[0] !== entry) return 'remove';
        const next = listView.add('<b>ok</b>', 'text/html');
        if (items[1] !== next || transfer.getData('text/html') !== '<b>ok</b>') return 'add';
        listView.clear();
        if (items.length !== 0 || transfer.files.length !== 0) return 'clear';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn data_transfer_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://data-transfer-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const transfer = new DataTransfer(); const items = transfer.items; const item = items.add('hello', 'text/plain');
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["DataTransfer", "types", "get", transfer, [], [poison]],
            ["DataTransfer", "items", "get", transfer, [], [poison]],
            ["DataTransfer", "dropEffect", "set", transfer, ['copy'], [poison]],
            ["DataTransfer", "setData", "method", transfer, ['text/plain', 'hello'], [poison, poison]],
            ["DataTransfer", "getData", "method", transfer, ['text/plain'], [poison]],
            ["DataTransferItem", "kind", "get", item, [], [poison]],
            ["DataTransferItem", "type", "get", item, [], [poison]],
            ["DataTransferItem", "getAsFile", "method", item, [], [poison]],
            ["DataTransferItemList", "length", "get", items, [], [poison]],
            ["DataTransferItemList", "clear", "method", items, [], [poison]],
        ];
        for (const realm of [window, other]) {
            for (const [interfaceName, name, kind, value, validArgs, invalidArgs] of cases) {
                const prototype = realm[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                const operation = kind === 'method' ? prototype[name] : descriptor && descriptor[kind];
                if (typeof operation !== 'function')
                    throw new Error(interfaceName + '.' + name + ': missing prototype member');
                const result = Reflect.apply(operation, value, validArgs);
                if (kind === 'get' && result === undefined)
                    throw new Error(interfaceName + '.' + name + ': genuine receiver lost native state');
                const author = new Proxy(value, {
                    get() { traps++; throw new Error('unexpected receiver get'); },
                    getPrototypeOf() { traps++; throw new Error('unexpected receiver prototype'); }
                });
                const revoked = Proxy.revocable(value, {}); revoked.revoke();
                for (const receiver of [null, undefined, {}, Object.create(value),
                                        Object.create(prototype), author, revoked.proxy]) {
                    let error;
                    try { Reflect.apply(operation, receiver, invalidArgs); }
                    catch (caught) { error = caught; }
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                        throw new Error(interfaceName + '.' + name + ': expected callee TypeError');
                }
            }
        }
        if (conversions !== 0 || traps !== 0)
            throw new Error('receiver validation ran author code before rejection');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}
