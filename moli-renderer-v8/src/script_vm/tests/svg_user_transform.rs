use super::*;

#[test]
fn svg_user_transform_preserves_native_state_identity_and_conversion_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-user-transform.test/");
    vm.eval(include_str!("svg_user_transform.js"))
        .expect("SVG user transform matrix should evaluate");
    assert_eq!(
        vm.eval("JSON.stringify(__svgUserTransformResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__svgUserTransformResults.complete && __svgUserTransformResults.total === 1035 && __svgUserTransformResults.passed === 1035")
            .unwrap(),
        "true"
    );
    vm.eval(include_str!("svg_user_transform_document.js"))
        .expect("SVG document replacement and signed-zero matrix should evaluate");
    assert_eq!(
        vm.eval(
            "JSON.stringify(__svgUserTransformDocumentResults.checks.filter(row => !row.passed))"
        )
        .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__svgUserTransformDocumentResults.complete && __svgUserTransformDocumentResults.total === 36 && __svgUserTransformDocumentResults.passed === 36")
            .unwrap(),
        "true"
    );
}

#[test]
fn svg_user_transform_borrowed_setters_reject_proxies_without_author_traps() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-proxies.test/");
    vm.eval(
        r#"
        globalThis.__transformRoot = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        globalThis.__transformPoint = __transformRoot.currentTranslate;
        globalThis.__transformTraps = 0;
        globalThis.__transformTrap = function() { __transformTraps++; throw Error('author trap'); };
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const scale = Object.getOwnPropertyDescriptor(SVGSVGElement.prototype, 'currentScale');
        const translate = Object.getOwnPropertyDescriptor(SVGSVGElement.prototype, 'currentTranslate');
        const x = Object.getOwnPropertyDescriptor(DOMPoint.prototype, 'x');
        scale.set.call(__transformRoot, 3);
        x.set.call(__transformPoint, 7);
        if (scale.get.call(__transformRoot) !== 3 || __transformRoot.currentScale !== 3 ||
            translate.get.call(__transformRoot) !== __transformPoint ||
            x.get.call(__transformPoint) !== 7 || __transformPoint.x !== 7) return 'native identity';
        for (const [fn, receiver] of [[scale.set, __transformRoot], [x.set, __transformPoint]]) {
            let conversions = 0, error;
            try { fn.call(new Proxy(receiver, {get:__transformTrap, getPrototypeOf:__transformTrap}), {valueOf() { conversions++; return 8; }}); }
            catch (caught) { error = caught; }
            if (!(error instanceof TypeError) || conversions !== 0) return 'author proxy';
        }
        return __transformTraps === 0 ? 'ok' : 'trap';
    })()"#).unwrap(), "ok");
}
