use super::*;

#[test]
fn borrowed_drag_items_and_lists_share_the_original_store() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const transfer = new DataTransfer();
        const items = transfer.items;
        const text = items.add('hello', 'text/plain');
        const file = new File(['data'], 'name.txt', {type: 'text/plain'});
        const entry = items.add(file);
        const entryProto = Object.getPrototypeOf(entry);
        const textProto = Object.getPrototypeOf(text);
        const itemsProto = Object.getPrototypeOf(items);
        if (Reflect.get(itemsProto, 'length', items) !== 2 || items[1] !== entry) return 'list';
        if (Reflect.get(entryProto, 'kind', entry) !== 'file' || Reflect.get(entryProto, 'type', entry) !== 'text/plain' || entryProto.getAsFile.call(entry) !== file)
            return 'file';
        if (Reflect.get(textProto, 'kind', text) !== 'string' || textProto.getAsFile.call(text) !== null) return 'string';
        itemsProto.remove.call(items, 0);
        if (items.length !== 1 || items[0] !== entry) return 'remove';
        const next = itemsProto.add.call(items, '<b>ok</b>', 'text/html');
        if (items[1] !== next || transfer.getData('text/html') !== '<b>ok</b>') return 'add';
        itemsProto.clear.call(items);
        if (items.length !== 0 || transfer.files.length !== 0) return 'clear';
        return 'ok';
    })()"#).unwrap();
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

#[test]
fn borrowed_data_transfer_shares_effects_and_string_data() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const drag = new DataTransfer();
        const proto = Object.getPrototypeOf(drag);
        if (Reflect.get(proto, 'items', drag) !== drag.items || Reflect.get(proto, 'files', drag) !== drag.files) return 'views';
        Reflect.set(proto, 'dropEffect', 'move', drag);
        Reflect.set(proto, 'effectAllowed', 'copyMove', drag);
        if (drag.dropEffect !== 'move' || drag.effectAllowed !== 'copyMove') return 'effects';
        const empty = drag.types;
        proto.setData.call(drag, 'text/plain', 'value');
        if (drag.getData('text') !== 'value' || Reflect.get(proto, 'types', drag) !== drag.types ||
            Reflect.get(proto, 'types', drag).join() !== 'text/plain' || empty.length !== 0) return 'data';
        drag.setData('text', 'next');
        if (proto.getData.call(drag, 'text/plain') !== 'next') return 'update';
        proto.clearData.call(drag);
        if (drag.items.length !== 0 || drag.types.length !== 0) return 'clear';
        let touched = false;
        try {
            DataTransfer.prototype.getData.call({}, { toString() { touched = true; } });
            return 'wrong receiver';
        } catch (e) {
            if (!(e instanceof TypeError) || touched) return 'conversion order';
        }
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn window_transfer_item_lists_keep_their_store_and_live_indices() {
    super::declarative_receivers::check_window_members(
        r#"
        const transfer = new other.DataTransfer();
        const list = transfer.items;
        const proto = realm.DataTransferItemList.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
        for (const member of [length, proto.add, proto.remove, proto.clear]) check(realm, list, member);
        Object.setPrototypeOf(list, null);
        const item = proto.add.call(list, 'data', 'text/plain');
        assert(length.call(list) === 1 && list[0].kind === 'string' && item.type === 'text/plain', 'stored string');
        assert(Object.hasOwn(list, '0') && !Reflect.deleteProperty(list, '0'), 'indexed item');
        proto.remove.call(list, 0);
        assert(length.call(list) === 0 && !Object.hasOwn(list, '0'), 'live removal');
        "#,
    );
}
