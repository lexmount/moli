use super::*;

#[test]
fn singular_transform_matrix_can_be_repaired_after_an_inverse_error() {
    let mut vm = new_parsed_test_vm(
        "https://transform-matrix-inverse-recovery.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const matrix = svg.createSVGTransform().matrix;
  matrix.a = 0;
  matrix.e = 3;
  let error;
  try { matrix.inverse(); }
  catch (exception) { error = exception.name; }
  matrix.a = 2;
  const inverse = matrix.inverse();
  return [error, matrix.a, matrix.e, inverse.a, inverse.e].join('|');
})()
"#,
        )
        .expect("recover a transform matrix after a failed inversion");
    assert_eq!(result, "InvalidStateError|2|3|0.5|-1.5");
}

#[test]
fn svg_matrix_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-matrix-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const matrix = svg.createSVGMatrix();
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGMatrix", "a", "get", matrix, [], [poison]],
            ["SVGMatrix", "b", "get", matrix, [], [poison]],
            ["SVGMatrix", "c", "get", matrix, [], [poison]],
            ["SVGMatrix", "d", "get", matrix, [], [poison]],
            ["SVGMatrix", "e", "get", matrix, [], [poison]],
            ["SVGMatrix", "f", "get", matrix, [], [poison]],
            ["SVGMatrix", "a", "set", matrix, [2], [poison]],
        ];
        for (const realm of [window, other]) {
            for (const [interfaceName, name, kind, value, validArgs, invalidArgs] of cases) {
                const prototype = realm[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                const operation = kind === 'method' ? prototype[name] : descriptor && descriptor[kind];
                if (typeof operation !== 'function')
                    throw new Error(interfaceName + '.' + name + ': missing prototype member');
                const result = Reflect.apply(operation, value, validArgs);
                if (kind === 'get' && result === undefined)
                    throw new Error(interfaceName + '.' + name + ': genuine receiver lost native state');
                const author = new Proxy(value, {
                    get() { traps++; throw new Error('unexpected receiver get'); },
                    getPrototypeOf() { traps++; throw new Error('unexpected receiver prototype'); }
                });
                const revoked = Proxy.revocable(value, {}); revoked.revoke();
                for (const receiver of [null, undefined, {}, Object.create(value),
                                        Object.create(prototype), author, revoked.proxy]) {
                    let error;
                    try { Reflect.apply(operation, receiver, invalidArgs); }
                    catch (caught) { error = caught; }
                    if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype)
                        throw new Error(interfaceName + '.' + name + ': expected callee TypeError');
                }
            }
        }
        if (conversions !== 0 || traps !== 0)
            throw new Error('receiver validation ran author code before rejection');
        'ok';
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_matrix_operations_use_registered_wrapper_components() {
    let mut vm = new_storage_html_test_vm("https://svg-matrix-values.test/");
    vm.eval(
        r#"
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        globalThis.matrix = svg.createSVGTransform().matrix;
        matrix.a = 2;
        matrix.e = 7;
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "matrix").into())
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .unwrap();
        let handler = v8::Object::new(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        assert_eq!(
            global.create_data_property(
                scope,
                crate::util::v8str(scope, "wrapped").into(),
                proxy.into()
            ),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        if (wrapped.a !== 2 || wrapped.e !== 7) return "components";
        wrapped.f = 9;
        if (matrix.f !== 9) return "write";
        const translated = wrapped.translate(3, 5);
        if (translated.e !== 13 || translated.f !== 14 || wrapped.e !== 7) return "translate";
        const result = svg.createSVGTransform().matrix.multiply(wrapped);
        if (result.a !== 2 || result.e !== 7 || result.f !== 9) return "multiply";
        try { wrapped.a = NaN; return "invalid"; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        return matrix.a === 2 ? "ok" : "mutation";
    })()"#
        )
        .unwrap(),
        "ok"
    );
}
