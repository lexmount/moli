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
fn borrowed_matrices_share_component_aliases_and_dimension_flags() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const mutable = new DOMMatrix([2, 0, 0, 3, 4, 5]);
        const immutable = new DOMMatrixReadOnly([1, 0, 0, 1, 9, 7]);
        const mutableProto = Object.getPrototypeOf(mutable);
        const immutableProto = Object.getPrototypeOf(immutable);
        if (Reflect.get(mutableProto, 'a', mutable) !== 2 || Reflect.get(mutableProto, 'm41', mutable) !== 4 || !Reflect.get(mutableProto, 'is2D', mutable) || Reflect.get(mutableProto, 'isIdentity', mutable)) return 'initial';
        Reflect.set(mutableProto, 'm11', 6, mutable);
        mutable.e = 10;
        if (mutable.a !== 6 || Reflect.get(mutableProto, 'm41', mutable) !== 10) return 'aliases';
        Reflect.set(mutableProto, 'm13', 1, mutable);
        if (mutable.m13 !== 1 || mutable.is2D || Reflect.get(mutableProto, 'is2D', mutable)) return 'dimensions';
        if (!Reflect.get(immutableProto, 'is2D', immutable) || Reflect.get(immutableProto, 'e', immutable) !== 9 || Reflect.get(immutableProto, 'm42', immutable) !== 7) return 'readonly';
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}
