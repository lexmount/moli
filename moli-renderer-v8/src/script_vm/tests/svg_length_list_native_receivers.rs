use super::*;

#[test]
fn svg_length_list_preserves_ownership_across_realms() {
    let mut vm = new_parsed_test_vm(
        "https://svg-length-list-preserves-ownership-across.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const text = svg("text");
                text.setAttribute("x", "10 20");
                const ns = "http://www.w3.org/2000/svg";
                const dest = child.document.createElementNS(ns, "text");
                const original = text.x.baseVal[0];
                const copy = dest.x.baseVal.appendItem(original);
                check(copy !== original && copy.value === 10, "copy attached length");
                check(Object.getPrototypeOf(copy) === child.SVGLength.prototype, "destination realm");
                original.value = 45;
                check(copy.value === 10 && text.x.baseVal.length === 2, "independent owner");
                const detached = child.document.createElementNS(ns, "svg").createSVGLength();
                detached.value = 12;
                check(text.x.baseVal.appendItem(detached) === detached, "reuse detached length");
                check(Object.getPrototypeOf(text.x.baseVal[2]) === child.SVGLength.prototype, "original realm");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_length_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-length-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const list = createSvg('text').x.baseVal; const item = svg.createSVGLength();
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGLengthList", "length", "get", list, [], [poison]],
            ["SVGLengthList", "numberOfItems", "get", list, [], [poison]],
            ["SVGLengthList", "clear", "method", list, [], [poison]],
            ["SVGLengthList", "appendItem", "method", list, [item], [poison]],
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
