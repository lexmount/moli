use super::*;

#[test]
fn svg_transform_methods_reject_invalid_receivers_before_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-lists.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_transform_method_receivers.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "5208");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 20))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "5208");
}

#[test]
fn svg_animated_value_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-animated-value-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const lengths = createSvg('text').x; const numbers = createSvg('text').rotate; const transforms = createSvg('rect').transform;
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGAnimatedLengthList", "baseVal", "get", lengths, [], [poison]],
            ["SVGAnimatedLengthList", "animVal", "get", lengths, [], [poison]],
            ["SVGAnimatedNumberList", "baseVal", "get", numbers, [], [poison]],
            ["SVGAnimatedNumberList", "animVal", "get", numbers, [], [poison]],
            ["SVGAnimatedTransformList", "baseVal", "get", transforms, [], [poison]],
            ["SVGAnimatedTransformList", "animVal", "get", transforms, [], [poison]],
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
fn svg_marker_orient_keeps_angle_and_type_live() {
    let mut vm = new_parsed_test_vm(
        "https://svg-marker-orient-keeps-angle-and.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const marker = svg("marker");
                const angle = marker.orientAngle;
                const type = marker.orientType;
                marker.orient = "90deg";
                check(angle.baseVal.value === 90 && angle.animVal.value === 90, "degrees");
                check(type.baseVal === 2 && type.animVal === 2, "angle type");
                marker.setAttribute("orient", "200grad");
                check(marker.orient === "200grad" && angle.baseVal.value === 180, "gradians");
                marker.setOrientToAuto();
                check(marker.orient === "auto" && type.baseVal === 1, "automatic");
                const sentinel = {};
                const error = caught(() => { marker.orient = {toString() { throw sentinel; }}; });
                check(error === sentinel && marker.orient === "auto", "failed coercion");
                marker.orient = "auto-start-reverse";
                check(marker.orientType === type && type.baseVal === 3, "retained enumeration");
                check(marker.orientAngle === angle, "retained angle");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_marker_angle_reads_preserve_precision_until_attribute_replacement() {
    let mut vm = new_storage_html_test_vm("https://svg-marker-angle-precision.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const marker = document.createElementNS("http://www.w3.org/2000/svg", "marker");
            const { baseVal: angle, animVal: anim } = marker.orientAngle;
            angle.value = 1234567;
            const text = marker.getAttribute("orient");
            if (Number(text) !== 1234570 || angle.valueAsString !== text ||
                angle.value !== 1234567 || anim.value !== 1234567) return "numeric write";
            marker.setAttribute("orient", text);
            if (angle.value !== 1234570 || anim.value !== 1234570) return "same text";

            angle.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_DEG, 180);
            angle.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD);
            if (marker.getAttribute("orient") !== "3.14159rad" ||
                Math.abs(angle.valueInSpecifiedUnits - Math.PI) > 1e-7 ||
                angle.value !== 180 || anim.value !== 180) return "converted";
            angle.valueAsString = "1.23456789rad";
            if (angle.valueAsString !== "1.23457rad" ||
                Math.abs(anim.valueInSpecifiedUnits - 1.23456789) > 1e-7) return "parsed";
            angle.valueInSpecifiedUnits = Math.PI;
            if (Math.abs(anim.valueInSpecifiedUnits - Math.PI) > 1e-7) return "specified";

            marker.setAttribute("orient", "45deg");
            if (angle.value !== 45 || anim.valueAsString !== "45deg") return "replaced";
            marker.removeAttribute("orient");
            return angle.value === 0 && anim.value === 0 ? "ok" : "removed";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_marker_angles_preserve_turns_only_in_attribute_context() {
    let mut vm = new_parsed_test_vm("https://svg-marker-angle.test/", "<!doctype html><body>");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const caught = fn => { try { fn(); } catch (error) { return error.name; } };
                const marker = svg("marker");
                const copy = svg("marker");
                const {baseVal: angle, animVal: anim} = marker.orientAngle;
                const type = marker.orientType;
                marker.setAttribute("orient", "0.25turn");
                check(angle.unitType === SVGAngle.SVG_ANGLETYPE_UNKNOWN && angle.value === 90 &&
                      angle.valueInSpecifiedUnits === .25 && angle.valueAsString === "0", "turn");
                copy.setOrientToAngle(angle);
                check(copy.getAttribute("orient") === "0.25turn", "copy");
                angle.value = 180;
                check(marker.getAttribute("orient") === "0.5turn" && anim.value === 180, "degrees");
                angle.valueInSpecifiedUnits = -.25;
                check(marker.getAttribute("orient") === "-0.25turn", "specified");
                angle.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_DEG);
                check(marker.getAttribute("orient") === "-90deg", "converted");
                for (const bad of ["0.25turn", "12 deg", "120DEG", "1.deg", "4e38rad"]) {
                    check(caught(() => angle.valueAsString = bad) === "SyntaxError" &&
                          angle.value === -90, bad);
                }
                check(caught(() => angle.convertToSpecifiedUnits(0)) === "NotSupportedError" &&
                      caught(() => angle.newValueSpecifiedUnits(0, 1)) === "NotSupportedError", "units");
                angle.valueAsString = "auto";
                check(marker.getAttribute("orient") === "auto" && type.animVal === 1, "automatic");
                angle.valueAsString = "1.000deg";
                check(angle.valueAsString === "1deg" && type.baseVal === 2, "normalized");
                const standalone = svg("svg").createSVGAngle();
                standalone.valueAsString = "2grad";
                standalone.valueAsString = "auto";
                check(standalone.valueAsString === "0" && standalone.unitType === 1, "standalone");
                return "ok";
            })()
            "#,
        ).unwrap(), "ok"
    );
}

#[test]
fn svg_marker_orient_accepts_registered_native_proxies_before_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-marker-proxy.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      globalThis.child = document.querySelector('iframe').contentWindow;
      globalThis.marker = child.document.implementation.createHTMLDocument('')
        .createElementNS('http://www.w3.org/2000/svg', 'marker');
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "marker");
        let target =
            v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, target, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        let key = crate::util::v8str(scope, "nativeMarker");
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
      for (const realm of [window, child]) {
        const {get, set} = Object.getOwnPropertyDescriptor(realm.SVGMarkerElement.prototype, 'orient');
        let conversions = 0;
        if (set.call(nativeMarker, {toString() { conversions++; return '90deg'; }}) !== undefined ||
            conversions !== 1 || get.call(nativeMarker) !== '90deg' ||
            marker.getAttribute('orient') !== '90deg' || marker.orientAngle.baseVal.value !== 90)
          return false;
        let traps = 0;
        const author = new Proxy(nativeMarker, {get() { traps++; throw 42; }, getPrototypeOf() { traps++; throw 42; }});
        const revoked = Proxy.revocable(nativeMarker, {}); revoked.revoke();
        for (const receiver of [author, revoked.proxy, Object.create(nativeMarker)]) {
          for (const invoke of [() => get.call(receiver), () => set.call(receiver,
            {toString() { conversions++; throw 42; }})]) {
            let error; try { invoke(); } catch (value) { error = value; }
            if (Object.getPrototypeOf(error) !== realm.TypeError.prototype || conversions !== 1 || traps !== 0)
              return false;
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
