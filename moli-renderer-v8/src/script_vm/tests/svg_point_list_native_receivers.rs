use super::*;

#[test]
fn polygon_and_polyline_point_getters_distinguish_their_owners() {
    let mut vm = new_parsed_test_vm(
        "https://svg-points-declaring-element.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const make = tag => document.createElementNS('http://www.w3.org/2000/svg', tag);
  const polygon = make('polygon'), polyline = make('polyline');
  for (const [el, other] of [[polygon, polyline], [polyline, polygon]]) {
    for (const key of ['points', 'animatedPoints']) {
      const get = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), key).get;
      const list = get.call(el);
      el.setAttribute('points', '1,2 3,4');
      if (get.call(el) !== list || list.numberOfItems !== 2) return 'live ' + key;
      try { get.call(other); return 'accepted ' + key; }
      catch (e) { if (!(e instanceof TypeError)) throw e; }
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("distinguish polygon and polyline point list receivers");
    assert_eq!(result, "ok");
}

#[test]
fn svg_point_list_native_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-point-list-native-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const list = createSvg('polygon').points; const item = svg.createSVGPoint();
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGPointList", "length", "get", list, [], [poison]],
            ["SVGPointList", "numberOfItems", "get", list, [], [poison]],
            ["SVGPointList", "clear", "method", list, [], [poison]],
            ["SVGPointList", "appendItem", "method", list, [item], [poison]],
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
