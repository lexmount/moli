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
fn borrowed_matrix_self_methods_update_and_return_the_receiver() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const matrix = new DOMMatrix([2, 0, 0, 4, 6, 8]);
        const proto = Object.getPrototypeOf(matrix);
        if (proto.translateSelf.call(matrix, 3, 2) !== matrix || matrix.e !== 12 || matrix.f !== 16) return 'translate';
        if (proto.preMultiplySelf.call(matrix, {a: 2, d: 0.5}) !== matrix || matrix.e !== 24 || matrix.f !== 8) return 'multiply';
        if (proto.invertSelf.call(matrix) !== matrix || matrix.a !== 0.25 || matrix.d !== 0.5) return 'inverse';
        if (matrix.e !== -6 || matrix.f !== -4) return 'origin';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
