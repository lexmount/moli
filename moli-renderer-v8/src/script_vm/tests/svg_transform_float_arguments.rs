use super::*;

#[test]
fn svg_set_matrix_checks_writability_before_alias_conflicts() {
    let mut vm = new_parsed_test_vm(
        "https://svg-set-matrix-checks-writability-before.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const group = svg("g");
                group.setAttribute("transform", "translate(2 3)");
                const base = group.transform.baseVal[0];
                const anim = group.transform.animVal[0];
                for (const realm of [window, child]) {
                    const set = realm.SVGTransform.prototype.setMatrix;
                    const reads = [];
                    const conflict = {
                        get a() { reads.push("a"); return 7; },
                        get m11() { reads.push("m11"); return 8; },
                    };
                    const error = caught(() => set.call(anim, conflict));
                    check(reads.join() === "a,m11", "read both dictionary members");
                    check(error instanceof realm.DOMException &&
                          error.name === "NoModificationAllowedError", "read-only transform");
                    const sentinel = {};
                    check(caught(() => set.call(anim, {get a() { throw sentinel; }})) === sentinel,
                          "conversion exception precedes writability");
                    check(caught(() => set.call(base, conflict)) instanceof realm.TypeError, "alias conflict");
                    check(group.getAttribute("transform") === "translate(2 3)", "failed writes are atomic");
                }
                const matrix = base.matrix;
                base.setMatrix({a: 7, m11: 7, d: 2});
                check(base.matrix === matrix && matrix.a === 7 && matrix.d === 2, "consistent aliases");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_transform_arguments_round_to_float_and_reject_float_overflow_before_mutation() {
    let mut vm = new_storage_test_vm("https://svg-transform-floats.test/");
    assert_eq!(vm.eval(r#"(() => {
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        const transform = svg.createSVGTransform();
        const value = 16777217;
        transform.setTranslate(value, -value);
        if (transform.matrix.e !== Math.fround(value) || transform.matrix.f !== Math.fround(-value)) return 'translate';
        transform.setScale(value, -value);
        if (transform.matrix.a !== Math.fround(value) || transform.matrix.d !== Math.fround(-value)) return 'scale';
        transform.setRotate(value, 0, 0);
        if (transform.angle !== Math.fround(value)) return 'rotate';
        for (const method of ['setSkewX', 'setSkewY']) {
            transform[method](12.345678901);
            if (transform.angle !== Math.fround(12.345678901)) return method;
        }
        const snapshot = () => JSON.stringify([transform.type,transform.angle,...['a','b','c','d','e','f'].map(key => transform.matrix[key])]);
        for (const [method, args] of [['setTranslate',[1,1e39]], ['setScale',[1e39,1]], ['setRotate',[1,1e39,0]], ['setSkewX',[1e39]], ['setSkewY',[1e39]]]) {
            const before = snapshot();
            try { transform[method](...args); return 'overflow accepted'; }
            catch (error) { if (!(error instanceof TypeError)) throw error; }
            if (snapshot() !== before) return 'mutation before conversion';
        }
        const sentinel = {};
        try { transform.setTranslate(1,{valueOf(){throw sentinel;}}); return 'conversion accepted'; }
        catch (error) { if (error !== sentinel) throw error; }
        return true;
    })()"#).unwrap(), "true");
}
