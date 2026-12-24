use super::*;

#[test]
fn svg_transform_list_copies_attached_items_and_detaches_replacements() {
    let mut vm = new_parsed_test_vm(
        "https://svg-transform-list-copies-attached-items.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const source = svg("g"), target = svg("g");
                source.setAttribute("transform", "translate(2 3) scale(4 5)");
                target.setAttribute("transform", "translate(1 1)");
                const list = target.transform.baseVal;
                const original = source.transform.baseVal.getItem(0);
                const copy = list.appendItem(original);
                check(copy !== original && list[1] === copy, "copy an attached item");
                original.setTranslate(20, 30);
                check(copy.matrix.e === 2 && source.transform.baseVal.length === 2, "independent values");
                const replacement = svg("svg").createSVGTransform();
                replacement.setTranslate(7, 8);
                check(list.replaceItem(replacement, 1) === replacement, "reuse a detached item");
                copy.setTranslate(50, 60);
                check(list.length === 2 && list[1] === replacement && list[1].matrix.e === 7,
                      "a replaced item no longer updates its former list");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_transform_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-transform-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const list = createSvg('rect').transform.baseVal; const item = svg.createSVGTransform();
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGTransformList", "length", "get", list, [], [poison]],
            ["SVGTransformList", "numberOfItems", "get", list, [], [poison]],
            ["SVGTransformList", "clear", "method", list, [], [poison]],
            ["SVGTransformList", "appendItem", "method", list, [item], [poison]],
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
