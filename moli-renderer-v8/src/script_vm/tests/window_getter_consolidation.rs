use super::*;

#[test]
fn replaceable_window_getters_use_native_receiver_validation() {
    let mut vm = new_parsed_test_vm(
        "https://window_getter_consolidation.test/",
        "<!doctype html><body></body>",
    );
    let result = vm.eval(r#"(() => {
        'use strict';
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const properties = [
            'innerWidth', 'innerHeight', 'outerWidth', 'outerHeight', 'devicePixelRatio',
            'scrollX', 'scrollY', 'pageXOffset', 'pageYOffset', 'event', 'viewport'
        ];
        for (const realm of [window, child]) {
            for (const name of properties) {
                const {get, set, enumerable, configurable} = Object.getOwnPropertyDescriptor(realm, name);
                if (!enumerable || !configurable || get.length !== 0 || set.length !== 1)
                    throw Error('accessor descriptor ' + name);
                for (const receiver of [{}, Object.create(realm), new Proxy(realm, {})]) {
                    for (const accessor of [get, set]) {
                        let caught;
                        try { accessor.call(receiver, 10); } catch (e) { caught = e; }
                        if (!(caught instanceof realm.TypeError)) throw Error('invalid receiver ' + name);
                    }
                }
                for (const target of [window, child]) {
                    const original = Object.getOwnPropertyDescriptor(target, name);
                    const before = target[name];
                    if (get.call(target) !== before) throw Error('receiver-owned value ' + name);
                    const replacement = {valueOf() { throw Error('unexpected conversion ' + name); }};
                    if (realm === target) target[name] = replacement;
                    else set.call(target, replacement);
                    const data = Object.getOwnPropertyDescriptor(target, name);
                    if (data.value !== replacement || !data.writable || !data.enumerable || !data.configurable)
                        throw Error('replacement descriptor ' + name);
                    if (get.call(target) !== before || (realm !== target && realm[name] === replacement))
                        throw Error('replacement changed native state ' + name);
                    Object.defineProperty(target, name, original);
                }
            }
        }
        return 'ok';
    })()"#).expect("native binding regression");
    assert_eq!(result, "ok");
}

#[test]
fn replacing_window_scroll_attributes_leaves_native_offsets_live() {
    let mut vm = new_parsed_test_vm(
        "https://window-offsets.test/",
        "<!doctype html><body style='margin:0;width:5000px;height:5000px'></body>",
    );
    let result = vm.eval(r#"(() => {
        'use strict';
        const x = Object.getOwnPropertyDescriptor(window, 'scrollX');
        const y = Object.getOwnPropertyDescriptor(window, 'pageYOffset');
        window.scrollX = 'x';
        window.pageYOffset = 'y';
        window.scrollTo(23, 41);
        window.scrollBy(2, 3);
        const values = [scrollX, pageYOffset, pageXOffset, scrollY, x.get.call(window), y.get.call(window)];
        Object.defineProperty(window, 'pageXOffset', {configurable: false});
        try { window.pageXOffset = 8; } catch (e) { values.push(e instanceof TypeError); }
        values.push(window.pageXOffset);
        return values.join(',');
    })()"#).expect("replacement should not change the viewport");
    assert_eq!(result, "x,y,25,44,25,44,true,25");
}
