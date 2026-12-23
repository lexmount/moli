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
fn registered_readonly_matrix_transforms_and_exports_use_the_original_values() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.original = new DOMMatrixReadOnly([2, 0, 0, 4, 6, 8]);
        void (globalThis.view = new Proxy(original, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm.eval(r###"(() => {
        const moved = view.translate(3, 2);
        if (moved.e !== 12 || moved.f !== 16 || moved === original) return 'translation';
        const p = view.inverse().transformPoint(view.transformPoint({x: 5, y: 4}));
        if (p.x !== 5 || p.y !== 4 || view.transformPoint({x: 5}).x !== 16) return 'point';
        const values = view.toFloat64Array();
        if (values[0] !== 2 || values[13] !== 8 || view.toFloat32Array()[5] !== 4) return 'export';
        values[0] = 100;
        if (view.toJSON().a !== 2 || original.e !== 6 || String(view) !== String(original)) return 'mutation';
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
