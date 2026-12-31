use super::*;

#[test]
fn svg_redraw_methods_convert_arguments_without_changing_dom_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-redraw-methods.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_redraw_compat.js")).unwrap();
    assert_eq!(vm.eval("__svgRedrawResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__svgRedrawResults.total").unwrap(), "2416");
    assert_eq!(
        vm.eval("JSON.stringify(__svgRedrawResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_redraw_methods_validate_before_argument_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-redraw-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        const detached = childWindow.document.implementation.createHTMLDocument('');
        globalThis.svgRoot = detached.createElementNS('http://www.w3.org/2000/svg', 'svg');
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            Object.setPrototypeOf(svgRoot, null);
            for (const realm of [window, childWindow]) {
                for (const [name, expected] of [['suspendRedraw', 1],
                        ['unsuspendRedraw', undefined], ['unsuspendRedrawAll', undefined],
                        ['forceRedraw', undefined]]) {
                    const fn = realm.SVGSVGElement.prototype[name];
                    if (fn.call(svgRoot, 1) !== expected) throw Error(name + ' bare receiver');
                    let traps = 0, conversions = 0;
                    const author = new Proxy(svgRoot, {
                        get() {traps++; throw 1;}, getPrototypeOf() {traps++; throw 2;}
                    });
                    const revoked = Proxy.revocable(svgRoot, {}); revoked.revoke();
                    for (const receiver of [author, revoked.proxy, Object.create(svgRoot)]) {
                        let error;
                        try {fn.call(receiver, {valueOf() {conversions++; return 0;}});}
                        catch (caught) {error = caught;}
                        if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype ||
                            traps !== 0 || conversions !== 0) throw Error(name + ' receiver check');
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
