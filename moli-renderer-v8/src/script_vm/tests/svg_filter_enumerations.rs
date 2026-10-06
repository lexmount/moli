use super::*;

#[test]
fn svg_filter_enumerations_reflect_native_attributes_with_webidl_receiver_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-enums.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_filter_enumerations.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "5744");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_filter_enumerations_support_borrowed_value_and_element_accessors() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-enum-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        const doc = childWindow.document.implementation.createHTMLDocument('');
        globalThis.definitions = [
            ['feComposite', 'SVGFECompositeElement', 'operator', 'arithmetic', 6],
            ['feGaussianBlur', 'SVGFEGaussianBlurElement', 'edgeMode', 'wrap', 2],
            ['feConvolveMatrix', 'SVGFEConvolveMatrixElement', 'edgeMode', 'none', 3],
            ['feMorphology', 'SVGFEMorphologyElement', 'operator', 'dilate', 2],
            ['feDisplacementMap', 'SVGFEDisplacementMapElement', 'xChannelSelector', 'A', 4],
        ];
        for (const [tag, , property, keyword] of definitions) {
            const element = doc.createElementNS('http://www.w3.org/2000/svg', tag);
            element.setAttribute(property, keyword);
            globalThis[tag] = element;
            globalThis[tag + 'Value'] = element[property];
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            for (const realm of [window, childWindow]) {
                const prototype = realm.SVGAnimatedEnumeration.prototype;
                const base = Object.getOwnPropertyDescriptor(prototype, 'baseVal');
                const anim = Object.getOwnPropertyDescriptor(prototype, 'animVal');
                for (const [tag, iface, property, keyword, expected] of definitions) {
                    const element = globalThis[tag];
                    const value = globalThis[tag + 'Value'];
                    const getter = Object.getOwnPropertyDescriptor(realm[iface].prototype, property).get;
                    if (getter.call(globalThis[tag]) !== value ||
                        base.get.call(value) !== expected || anim.get.call(value) !== expected) {
                        throw Error('native receiver lost identity or reflected value');
                    }
                    let conversions = 0;
                    base.set.call(value, {valueOf() {conversions++; return expected + 65536;}});
                    if (conversions !== 1 || element.getAttribute(property) !== keyword ||
                        value.baseVal !== expected || value.animVal !== expected) throw Error('native writeback');
                    let traps = 0;
                    const author = new Proxy(value, {
                        get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
                    });
                    const revoked = Proxy.revocable(value, {}); revoked.revoke();
                    for (const receiver of [author, revoked.proxy, Object.create(value)]) {
                        for (const fn of [base.get, anim.get, base.set]) {
                            let error;
                            try {fn.call(receiver, {valueOf() {conversions++; return expected;}});}
                            catch (caught) {error = caught;}
                            if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype ||
                                conversions !== 1 || traps !== 0) throw Error('invalid proxy receiver');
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
