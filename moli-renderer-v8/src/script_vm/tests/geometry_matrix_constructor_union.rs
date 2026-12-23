use super::*;

#[test]
fn geometry_matrix_constructors_convert_string_or_sequence_in_the_callee_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://geometry-matrix-union.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            globalThis.matrixConstructorChecks = [
                probe(globalThis, false),
                probe(document.getElementById('child').contentWindow, false)
            ];
            return matrixConstructorChecks.map(result => result.total).join(',');
        }})()"#,
        include_str!("geometry_matrix_constructor_union.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "64,64");
    assert_eq!(
        vm.eval("JSON.stringify(matrixConstructorChecks.flatMap(result => result.failures))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn registered_matrices_share_component_aliases_and_dimension_flags() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.mutable = new DOMMatrix([2, 0, 0, 3, 4, 5]);
        globalThis.immutable = new DOMMatrixReadOnly([1, 0, 0, 1, 9, 7]);
        globalThis.view = new Proxy(mutable, {});
        void (globalThis.readView = new Proxy(immutable, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view", "readView"]);
    let result = vm
        .eval(
            r###"(() => {
        if (view.a !== 2 || view.m41 !== 4 || !view.is2D || view.isIdentity) return 'initial';
        view.m11 = 6;
        mutable.e = 10;
        if (mutable.a !== 6 || view.m41 !== 10) return 'aliases';
        view.m13 = 1;
        if (mutable.m13 !== 1 || mutable.is2D || view.is2D) return 'dimensions';
        if (!readView.is2D || readView.e !== 9 || readView.m42 !== 7) return 'readonly';
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
