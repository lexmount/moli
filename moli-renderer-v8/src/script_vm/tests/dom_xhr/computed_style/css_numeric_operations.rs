use super::*;

#[test]
fn css_numeric_operations_preserve_brands_realms_and_conversion_order() {
    let mut vm = new_parsed_test_vm(
        "https://css-numeric-operations.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    assert_eq!(
        vm.eval(include_str!("css_numeric_operations.js")).unwrap(),
        "true"
    );
}

#[test]
fn css_numeric_operations_retain_special_values_and_type_constraints() {
    let mut vm = new_storage_test_vm("https://css-numeric-special-values.test/");
    assert_eq!(vm.eval(r#"(() => {
        const check = (ok, message) => { if (!ok) throw new Error(message); };
        check(Object.is(CSS.number(0).min(-0).value, -0), 'min signed zero');
        check(Object.is(CSS.number(-0).max(0).value, 0), 'max signed zero');
        check(Object.is(new CSSMathMin(0, -0).to('number').value, -0), 'sum min signed zero');
        check(Object.is(new CSSMathMax(-0, 0).to('number').value, 0), 'sum max signed zero');
        const infinity = CSS.number(Number.MAX_VALUE).mul(2);
        const nan = infinity.sub(infinity);
        check(infinity.value === Infinity && Number.isNaN(nan.value), 'double overflow and NaN');
        check(!nan.equals(nan), 'NaN is unequal even on the same object');
        check(Number.isNaN(CSS.number(1).min(nan).value), 'min propagates NaN');
        check(Number.isNaN(CSS.number(1).max(nan).value), 'max propagates NaN');
        check(Number.isNaN(new CSSMathClamp(0, nan, 10).to('number').value), 'clamp propagates NaN');
        check(new CSSMathClamp(20, 0, 10).to('number').value === 20, 'clamp lower bound wins');
        const precise = new CSSMathSum(CSS.px(16777216), CSS.px(1));
        check(precise.to('px').value === 16777217, 'double-precision style algebra');
        const terms = precise.toSum('px', 'in').values;
        check(terms[0].value === 16777217 && terms[1].value === 0, 'ordered duplicate dimensions');
        const length = CSS.px(1).add(CSS.percent(2));
        const angle = CSS.deg(1).add(CSS.percent(2));
        for (const method of ['mul', 'div']) {
            try { length[method](angle); return false; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        for (const method of ['min', 'max']) {
            try { CSS.number(1)[method](CSS.px(1)); return false; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn css_numeric_operations_bound_expansion_and_share_deep_graph_work() {
    let mut vm = new_storage_test_vm("https://css-numeric-graphs.test/");
    assert_eq!(vm.eval(r#"(() => {
        const check = (ok, message) => { if (!ok) throw new Error(message); };
        let a = CSS.number(1), b = CSS.number(1);
        for (let i = 0; i < 3000; ++i) {
            a = new CSSMathNegate(a); b = new CSSMathNegate(b);
        }
        check(a.equals(b) && a.to('number').value === 1, 'deep graph');
        const leaf = CSS.number(1);
        a = leaf; b = CSS.number(1);
        for (let i = 0; i < 200; ++i) {
            a = new CSSMathSum(a, a); b = new CSSMathSum(b, b);
        }
        check(a.equals(b) && a.to('number').value === 2 ** 200, 'shared DAG');
        leaf.value = 3;
        check(!a.equals(b) && a.to('number').value === 3 * 2 ** 200, 'fresh mutable values');
        let expansion = new CSSMathSum(CSS.px(1), CSS.em(1));
        for (let i = 0; i < 6; ++i) expansion = new CSSMathProduct(expansion, expansion);
        try { expansion.toSum(); return false; } catch (e) { if (!(e instanceof RangeError)) throw e; }
        check(CSS.px(4).to('px').value === 4, 'realm remains usable after resource limit');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn css_numeric_writes_snapshot_math_and_transform_operands_before_serialization() {
    let mut vm = new_parsed_test_vm("https://css-numeric-writes.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(
            r#"(() => {
        const check = (ok, message) => { if (!ok) throw new Error(message); };
        const el = document.body, map = el.attributeStyleMap;
        for (const n of [123456.25, 1.234567890123]) {
            const x = CSS.px(n);
            map.set("width", new CSSMathSum(x));
            check(map.get("width").value === n, "single term");
            map.set("width", new CSSMathSum(x, CSS.percent(25)));
            map.set("transform", new CSSTransformValue([new CSSTranslate(x, CSS.px(0))]));
            x.value = 9;
            const sum = map.get("width");
            check(sum instanceof CSSMathSum && sum.values[0].value === n &&
                sum.values[1].unit === "percent" && sum.values[1].value === 25, "mixed sum");
            const translate = map.get("transform")[0];
            check(translate.is2D && translate.x.value === n, "translate");
            translate.x.value = 8;
            check(map.get("transform")[0].x.value === n, "fresh read");
            const m = new DOMMatrix([1, 0, 0, 1, n, 0]);
            map.set("transform", new CSSTransformValue([new CSSMatrixComponent(m)]));
            m.e = 3;
            check(map.get("transform")[0].matrix.e === n, "matrix");
        }
        map.set("width", new CSSMathSum(CSS.px(-1)));
        check(String(map.get("width")) === "calc(-1px)", "deferred range check");
        let invalid = false;
        try { map.set("width", new CSSMathSum(CSS.s(2))); }
        catch (e) { invalid = e instanceof TypeError; }
        check(invalid && String(map.get("width")) === "calc(-1px)", "atomic rejection");
        const n = 1.234567890123;
        map.set("width", new CSSMathSum(CSS.px(n)));
        el.style.width = n + "px";
        check(map.get("width").value === Math.fround(n), "ordinary CSS replacement");
        return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn typed_om_constructor_templates_match_their_prototypes_and_web_idl_arity() {
    let mut vm = new_storage_test_vm("https://css-typed-om-templates.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
        const px = CSS.px(2), deg = CSS.deg(10);
        const cases = [
            [CSSMathSum, 0, "values", px], [CSSMathProduct, 0, "values", 2],
            [CSSMathMin, 0, "values", px], [CSSMathMax, 0, "values", px],
            [CSSMathNegate, 1, "value", px], [CSSMathInvert, 1, "value", 2],
            [CSSMathClamp, 3, "upper", 1, 2, 3],
            [CSSTranslate, 2, "z", px, px], [CSSScale, 2, "x", 1, 3],
            [CSSRotate, 1, "angle", deg], [CSSSkew, 2, "ay", deg, deg],
            [CSSSkewX, 1, "ax", deg], [CSSSkewY, 1, "ay", deg],
            [CSSPerspective, 1, "length", px],
            [CSSMatrixComponent, 1, "matrix", new DOMMatrix()]
        ];
        for (const [C, length, name, ...args] of cases) {
            const instance = new C(...args);
            const descriptor = Object.getOwnPropertyDescriptor(C.prototype, name);
            if (C.length !== length || instance.constructor !== C ||
                !descriptor?.enumerable || descriptor.get.call(instance) === undefined) {
                throw new Error(C.name);
            }
        }
        return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn css_style_property_maps_keep_compound_numeric_snapshots_without_display_rounding() {
    let mut vm = new_parsed_test_vm(
        "https://css-numeric-snapshots.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const equal = (actual, expected, label) => {
            if (actual !== expected) throw new Error(label + ': ' + actual + ' != ' + expected);
        };
        for (const realm of [window, document.getElementById('child').contentWindow]) {
            const element = realm.document.createElement('div');
            realm.document.body.append(element);
            const sheet = new realm.CSSStyleSheet();
            sheet.replaceSync('div { width: 1px; }');
            for (const [style, map] of [[element.style, element.attributeStyleMap], [sheet.cssRules[0].style, sheet.cssRules[0].styleMap]]) {
                const left = CSS.px(1000001);
                const expression = new CSSMathSum(left, CSS.px(-1000000));
                expression.toString = () => { throw new Error('author stringifier'); };
                map.set('width', expression);
                const snapshot = map.get('width');
                equal(snapshot.to('px').value, 1, 'cancellation retains the native double');
                if (!(snapshot instanceof realm.CSSMathSum)) throw new Error('snapshot realm/type');
                left.value = 3;
                snapshot.values[0].value = 99;
                equal(map.get('width').to('px').value, 1, 'independent declaration snapshot');
                style.setProperty('color', 'red');
                equal(map.get('width').to('px').value, 1, 'unrelated mutation');
                style.setProperty('width', '8px');
                equal(map.get('width').to('px').value, 8, 'CSSOM invalidation');
                map.set('transition-duration', new CSSMathSum(CSS.s(1000001), CSS.s(-1000000)));
                map.append('transition-duration', CSS.s(2));
                const values = map.getAll('transition-duration');
                equal(values.length, 2, 'appended numeric list');
                equal(values[0].to('s').value, 1, 'original list precision');
                equal(values[1].to('s').value, 2, 'appended list value');
                style.removeProperty('transition-duration');
                equal(map.has('transition-duration'), false, 'removal invalidation');
            }
        }
        const element = document.body.appendChild(document.createElement('div'));
        element.attributeStyleMap.set('width', new CSSMathSum(CSS.px(1000001), CSS.px(-1000000)));
        equal(element.computedStyleMap().get('width').to('px').value, 1, 'computed cancellation');
        return true;
    })()"#).unwrap(), "true");
}
