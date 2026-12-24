use super::*;

#[test]
fn svg_text_position_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-text-position-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const text = createSvg('text');
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGTextPositioningElement", "x", "get", text, [], [poison]],
            ["SVGTextPositioningElement", "y", "get", text, [], [poison]],
            ["SVGTextPositioningElement", "dx", "get", text, [], [poison]],
            ["SVGTextPositioningElement", "dy", "get", text, [], [poison]],
            ["SVGTextPositioningElement", "rotate", "get", text, [], [poison]],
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
fn svg_text_content_getters_allocate_in_the_element_realm() {
    let mut vm = new_parsed_test_vm(
        "https://svg-text-content-getters-allocate-in.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                for (const [owner, caller] of [[window, child], [child, window]]) {
                    for (const tag of ["text", "tspan", "textPath"]) {
                        const node = owner.document.createElementNS("http://www.w3.org/2000/svg", tag);
                        for (const [name, type] of [["textLength", owner.SVGAnimatedLength],
                                                     ["lengthAdjust", owner.SVGAnimatedEnumeration]]) {
                            const proto = caller.SVGTextContentElement.prototype;
                            const getter = Object.getOwnPropertyDescriptor(proto, name).get;
                            const value = getter.call(node);
                            check(Object.getPrototypeOf(value) === type.prototype, tag + " " + name + " realm");
                            check(node[name] === value, "owner getter shares the first wrapper");
                            const cloned = getter.call(node.cloneNode(false));
                            check(cloned !== value && cloned instanceof type, "clone wrapper");
                        }
                    }
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_text_position_lists_keep_the_element_realm_across_borrowed_getters() {
    let mut vm = new_storage_html_test_vm("https://svg-text-list-realm.test/");
    let result = vm.eval(r#"
        (() => {
            const frame = document.createElement('iframe');
            document.body.append(frame);
            const child = frame.contentWindow;
            const text = child.document.createElementNS('http://www.w3.org/2000/svg', 'text');
            for (const name of ['x', 'y', 'dx', 'dy', 'rotate']) {
                text.setAttribute(name, '3 7');
                const proto = SVGTextPositioningElement.prototype;
                const list = Object.getOwnPropertyDescriptor(proto, name).get.call(text);
                const type = name === 'rotate' ? 'NumberList' : 'LengthList';
                if (list !== text[name]) return name + ' identity';
                if (!(list instanceof child['SVGAnimated' + type])) return name + ' wrapper';
                for (const value of [list.baseVal, list.animVal]) {
                    if (!(value instanceof child['SVG' + type])) return name + ' prototype';
                    if (value.numberOfItems !== 2 || value.getItem(1).value !== 7) return name + ' values';
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}
