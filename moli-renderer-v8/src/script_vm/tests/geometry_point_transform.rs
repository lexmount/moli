use super::*;

#[test]
fn geometry_point_transforms_preserve_2d_coordinates_and_use_full_3d_arithmetic() {
    let mut vm = new_storage_page_task_executor_test_vm("https://geometry-point-transform.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            globalThis.pointTransformChecks = [
                probe(globalThis),
                probe(document.getElementById('child').contentWindow)
            ];
            return pointTransformChecks.map(result => result.total).join(',');
        }})()"#,
        include_str!("geometry_point_transform.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "88,88");
    assert_eq!(
        vm.eval("JSON.stringify(pointTransformChecks.flatMap(result => result.failures))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn borrowed_readonly_matrix_transforms_and_exports_use_the_original_values() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const original = new DOMMatrixReadOnly([2, 0, 0, 4, 6, 8]);
        const proto = Object.getPrototypeOf(original);
        const moved = proto.translate.call(original, 3, 2);
        if (moved.e !== 12 || moved.f !== 16 || moved === original) return 'translation';
        const p = proto.inverse.call(original).transformPoint(proto.transformPoint.call(original, {x: 5, y: 4}));
        if (p.x !== 5 || p.y !== 4 || proto.transformPoint.call(original, {x: 5}).x !== 16) return 'point';
        const values = proto.toFloat64Array.call(original);
        if (values[0] !== 2 || values[13] !== 8 || proto.toFloat32Array.call(original)[5] !== 4) return 'export';
        values[0] = 100;
        if (proto.toJSON.call(original).a !== 2 || original.e !== 6 || proto.toString.call(original) !== String(original)) return 'mutation';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
