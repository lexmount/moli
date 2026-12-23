use super::*;

#[test]
fn matrix_dictionaries_convert_ancestors_before_own_members() {
    let mut vm = new_storage_page_task_executor_test_vm("https://matrix-dictionary-order.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("geometry_matrix_dictionary_order.js"))
        .unwrap();
    assert_eq!(
        vm.eval("__matrixDictionaryOrderResults.complete").unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("__matrixDictionaryOrderResults.total").unwrap(),
        "1440"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__matrixDictionaryOrderResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn registered_matrix_self_methods_update_native_values_and_return_the_caller() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.matrix = new DOMMatrix([2, 0, 0, 4, 6, 8]);
        void (globalThis.view = new Proxy(matrix, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm.eval(r###"(() => {
        if (view.translateSelf(3, 2) !== view || matrix.e !== 12 || matrix.f !== 16) return 'translate';
        if (view.preMultiplySelf({a: 2, d: 0.5}) !== view || matrix.e !== 24 || matrix.f !== 8) return 'multiply';
        if (view.invertSelf() !== view || matrix.a !== 0.25 || matrix.d !== 0.5) return 'inverse';
        if (matrix.e !== -6 || matrix.f !== -4) return 'origin';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
