use super::*;

#[test]
fn svg_transform_matrix_validation_respects_read_only_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-matrix-order.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_transform_matrix_order.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "108");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "108");
}

#[test]
fn svg_geometry_methods_validate_native_receivers_before_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-geometry-methods.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_geometry_methods.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "2174");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_geometry_methods_use_registered_proxy_geometry_without_author_traps() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-geometry-method-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        const detached = childWindow.document.implementation.createHTMLDocument('');
        globalThis.rect = detached.createElementNS('http://www.w3.org/2000/svg', 'rect');
        rect.setAttribute('x', '2'); rect.setAttribute('y', '3');
        rect.setAttribute('width', '10'); rect.setAttribute('height', '10');
        "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "rect");
        let rect = global.get(scope, key.into()).unwrap();
        let rect = v8::Local::<v8::Object>::try_from(rect).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, rect, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        let key = crate::util::v8str(scope, "nativeProxy");
        assert_eq!(
            global.create_data_property(scope, key.into(), proxy.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            for (const realm of [window, childWindow]) {
                const graphics = realm.SVGGraphicsElement.prototype;
                const geometry = realm.SVGGeometryElement.prototype;
                const point = geometry.getPointAtLength.call(nativeProxy, 5);
                if (point.x !== 7 || point.y !== 3 ||
                    Object.getPrototypeOf(point) !== realm.DOMPoint.prototype ||
                    geometry.getTotalLength.call(nativeProxy) !== 40 ||
                    !geometry.isPointInFill.call(nativeProxy, {x: 5, y: 5})) {
                    throw Error('native proxy geometry or result realm');
                }
                const box = graphics.getBBox.call(nativeProxy);
                if (Object.getPrototypeOf(box) !== realm.DOMRect.prototype) throw Error('box realm');
                graphics.getCTM.call(nativeProxy);
                graphics.getScreenCTM.call(nativeProxy);
                geometry.isPointInStroke.call(nativeProxy, {x: 5, y: 5});
                let traps = 0, conversions = 0;
                const author = new Proxy(nativeProxy, {
                    get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
                });
                const revoked = Proxy.revocable(nativeProxy, {}); revoked.revoke();
                for (const receiver of [author, revoked.proxy, Object.create(nativeProxy)]) {
                    for (const method of [graphics.getBBox, graphics.getCTM, graphics.getScreenCTM,
                        geometry.isPointInFill, geometry.isPointInStroke, geometry.getTotalLength,
                        geometry.getPointAtLength]) {
                        let error;
                        const argument = {get x() {conversions++; return 0;},
                            valueOf() {conversions++; return 0;}};
                        try {method.call(receiver, argument);} catch (caught) {error = caught;}
                        if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype ||
                            traps !== 0 || conversions !== 0) throw Error('author proxy accepted');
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

#[test]
fn path_distance_queries_refresh_after_data_edits_without_mutating_previous_points() {
    let mut vm = new_parsed_test_vm(
        "https://svg-path-distance-edit.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
  path.setAttribute('d', 'M0 0 L3 4 L6 4');
  const first = path.getPointAtLength(6);
  path.setAttribute('d', 'M0 0 L0 20');
  const second = path.getPointAtLength(6);
  const near = (a, b) => Math.abs(a - b) < 1e-5;
  return [
    near(first.x, 4), near(first.y, 4), near(second.x, 0), near(second.y, 6),
    near(path.getTotalLength(), 20), first !== second,
  ].join('|');
})()
"#,
        )
        .expect("refresh SVG distance queries after path data changes");
    assert_eq!(result, "true|true|true|true|true|true");
}

#[test]
fn svg_distance_queries_distinguish_empty_paths_from_zero_length_geometry() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-empty-paths.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_geometry_path_states.js"))
        .unwrap();
    assert_eq!(vm.eval("__svgGeometryResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__svgGeometryResults.total").unwrap(), "3616");
    assert_eq!(
        vm.eval("JSON.stringify(__svgGeometryResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]",
    );
}

#[test]
fn svg_transform_lists_keep_item_ownership_and_matrix_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-lists.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_transform_list_items.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "1134");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 20))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "1134");
}

#[test]
fn mixed_absolute_line_units_use_one_coordinate_space_for_distance_clamping() {
    let mut vm = new_parsed_test_vm(
        "https://svg-line-mixed-unit-clamping.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const line = svg.appendChild(document.createElementNS(svg.namespaceURI, 'line'));
  line.setAttribute('x1', '0.5in');
  line.setAttribute('y1', '1pc');
  line.setAttribute('x2', '1in');
  line.setAttribute('y2', '12pt');
  document.body.append(svg);
  const mid = line.getPointAtLength(24);
  return [
    line.getTotalLength(), mid.x, mid.y,
    line.getPointAtLength(-1).x, line.getPointAtLength(400).x,
  ].join('|');
})()
"#,
        )
        .expect("clamp line distances after converting mixed absolute SVG units");
    assert_eq!(result, "48|72|16|48|96");
}

#[test]
fn svg_distance_queries_use_webidl_float_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-geometry-float.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_geometry_float.js")).unwrap();
    assert_eq!(vm.eval("__svgFloatResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__svgFloatResults.total").unwrap(), "1024");
    assert_eq!(
        vm.eval("JSON.stringify(__svgFloatResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_geometric_fill_uses_the_cascade_and_ignores_visual_paint() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-geometric-fill.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
            document.body.innerHTML = '<style>.rings {fill-rule: evenodd}</style>' +
              '<svg xmlns="http://www.w3.org/2000/svg"><path class="rings" fill="none" ' +
              'd="M0 0H10V10H0Z M2 2H8V8H2Z"/></svg>';
            const path = document.querySelector('path');
            const center = {x: 5, y: 5};
            if (path.isPointInFill(center) || !path.isPointInFill({x: 2, y: 5})) throw Error('CSS evenodd');
            path.style.fillRule = 'nonzero';
            if (!path.isPointInFill(center)) throw Error('inline rule overrides stylesheet');
            path.removeAttribute('class'); path.style.fillRule = '';
            path.parentNode.setAttribute('fill-rule', 'evenodd');
            if (path.isPointInFill(center)) throw Error('inherited rule');
            path.setAttribute('fill-rule', 'nonzero');
            for (const fill of ['none', 'transparent', 'red']) {
                path.setAttribute('fill', fill);
                if (!path.isPointInFill(center)) throw Error('paint affected geometry');
            }
            for (const value of [NaN, Infinity, -Infinity]) {
                if (path.isPointInFill({x: value, y: 5}) || path.isPointInFill({x: 5, y: value})) {
                    throw Error('nonfinite coordinate');
                }
            }
            return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn svg_geometric_stroke_uses_the_current_path_and_stroke_style() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-geometric-stroke.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
            document.body.innerHTML = '<style>g {stroke: none; stroke-width: 10%}</style>' +
              '<svg viewBox="0 0 100 100"><g><path d="M 5 0 H 80"/></g></svg>';
            const path = document.querySelector('path');
            const hit = (x, y) => path.isPointInStroke({x, y});
            if (!hit(10, 4) || hit(10, 6)) throw Error('inherited width in SVG user units');
            path.style.d = 'path("M 5 20 H 80")';
            if (hit(10, 0) || !hit(10, 20)) throw Error('current path style');

            path.style.strokeLinecap = 'round';
            if (!hit(2, 20)) throw Error('round line cap');
            path.style.strokeLinecap = 'butt';
            if (hit(2, 20)) throw Error('butt line cap');

            path.style.strokeDasharray = '2 2';
            path.setAttribute('pathLength', '15');
            if (!hit(12, 20) || hit(20, 20)) throw Error('pathLength scales the dash pattern');
            path.style.strokeDashoffset = '2';
            if (hit(12, 20) || !hit(20, 20)) throw Error('pathLength scales the dash offset');
            if (hit(NaN, 20)) throw Error('nonfinite coordinate');

            path.style.display = 'none';
            if (hit(20, 20)) throw Error('display none');
            path.style.display = '';
            path.remove();
            if (hit(20, 20)) throw Error('detached path');
            return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}
