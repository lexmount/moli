use super::*;

#[test]
fn svg_href_distinguishes_empty_missing_and_namespaced_values() {
    let mut vm = new_parsed_test_vm(
        "https://svg-href-distinguishes-empty-missing-and.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const svg = tag => document.createElementNS("http://www.w3.org/2000/svg", tag);
                const xlink = "http://www.w3.org/1999/xlink";
                for (const tag of ["image", "use", "textPath"]) {
                    const element = svg(tag);
                    const value = element.href;
                    const expect = expected => {
                        check(element.href === value, tag + " wrapper");
                        check(value.baseVal === expected && value.animVal === expected, tag + " " + expected);
                    };
                    element.setAttribute("xlink:href", "lookalike");
                    element.setAttributeNS("urn:other", "other:href", "wrong namespace");
                    expect("");
                    element.setAttributeNS(xlink, "xlink:href", "legacy");
                    expect("legacy");
                    element.setAttribute("href", "current");
                    expect("current");
                    element.setAttribute("href", "");
                    expect("");
                    element.removeAttribute("href");
                    expect("legacy");
                    element.removeAttributeNS(xlink, "href");
                    expect("");
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_fit_to_view_box_accessors_require_the_specific_element_interface() {
    let mut vm = new_parsed_test_vm(
        "https://svg-viewbox-declaring-element.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const nodes = ['svg', 'symbol', 'marker', 'pattern', 'view'].map(tag =>
    document.createElementNS('http://www.w3.org/2000/svg', tag));
  for (const [i, node] of nodes.entries()) {
    for (const name of ['viewBox', 'preserveAspectRatio']) {
      const get = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), name).get;
      if (get.call(node) !== node[name]) return 'identity ' + name;
      try { get.call(nodes[(i + 1) % nodes.length]); return 'borrowed ' + name; }
      catch (e) { if (!(e instanceof TypeError)) throw e; }
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("validate viewBox attributes against the declaring SVG element");
    assert_eq!(result, "ok");
}

#[test]
fn svg_image_aspect_ratio_receivers_reject_forgery_before_conversion_in_the_callee_realm() {
    let mut vm = new_storage_html_test_vm("https://svg-image-aspect-ratio-receivers.test/");
    let result = vm.eval(r#"
        document.body.innerHTML = '<iframe></iframe>';
        const other = document.querySelector('iframe').contentWindow;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(ns, 'svg'); document.body.append(svg);
        const createSvg = name => {const node=document.createElementNS(ns,name); svg.append(node); return node;};
        const image = createSvg('image');
        let conversions = 0;
        let traps = 0;
        const poison = {
            [Symbol.toPrimitive]() { conversions++; return '3'; },
            get subtree() { conversions++; throw new Error('unexpected options conversion'); }
        };
        const cases = [
            ["SVGImageElement", "preserveAspectRatio", "get", image, [], [poison]],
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
