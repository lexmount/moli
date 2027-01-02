use super::*;

#[test]
fn svg_root_value_factories_create_fresh_native_values_in_the_callee_realm() {
    let mut vm = new_parsed_test_vm(
        "https://svg-value-factories.test/",
        "<!doctype html><html><body><iframe></iframe></body></html>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const ns = 'http://www.w3.org/2000/svg';
      const child = document.querySelector('iframe').contentWindow;
      const check = (ok, label) => { if (!ok) throw Error(label); };
      const error = f => { try { f(); } catch (e) { return e; } };
      for (const realm of [window, child]) {
        for (const doc of [realm.document, realm.document.implementation.createHTMLDocument('')]) {
          const svg = doc.createElementNS(ns, 'svg');
          for (const [method, type] of [['createSVGNumber', 'SVGNumber'], ['createSVGLength', 'SVGLength']]) {
            const descriptor = Object.getOwnPropertyDescriptor(realm.SVGSVGElement.prototype, method);
            check(descriptor.enumerable && descriptor.writable && descriptor.configurable, 'method descriptor');
            const fn = descriptor.value;
            check(fn.name === method && fn.length === 0, 'method name and length');
            const first = fn.call(svg);
            const second = fn.call(svg);
            check(first instanceof realm[type] && Object.getPrototypeOf(first) === realm[type].prototype, 'native value prototype');
            check(first !== second && first.value === 0 && second.value === 0, 'fresh zero values');
            first.value = 12;
            check(first.value === 12 && second.value === 0, 'independent values');
            check(error(() => new realm[type]()) instanceof realm.TypeError, 'illegal interface constructor');
            if (type === 'SVGLength') {
              check(second.unitType === realm.SVGLength.SVG_LENGTHTYPE_NUMBER, 'default unit');
              first.valueAsString = '6px';
              check(first.value === 6 && first.unitType === realm.SVGLength.SVG_LENGTHTYPE_PX, 'mutable standalone length');
            }
            for (const receiver of [{}, Object.create(svg), new Proxy(svg, {}), doc.createElementNS(ns, 'rect')]) {
              check(error(() => fn.call(receiver)) instanceof realm.TypeError, 'invalid factory receiver');
            }
          }
        }
      }
      const otherSvg = child.document.createElementNS(ns, 'svg');
      for (const [method, type] of [['createSVGNumber', 'SVGNumber'], ['createSVGLength', 'SVGLength']]) {
        const value = SVGSVGElement.prototype[method].call(otherSvg);
        check(value instanceof window[type] && !(value instanceof child[type]), 'callee realm allocation');
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn svg_length_list_items_remain_live_until_removed() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        r#"<!doctype html><body><svg><text x="4 7">ab</text></svg>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const text = document.querySelector('text');
  const list = text.x.baseVal;
  const item = list.getItem(0);
  item.value = 9;
  const log = [item === list.getItem(0), list.getItem(0).value];
  const removed = list.removeItem(0);
  item.value = 12;
  return [...log, removed === item, list.numberOfItems, list.getItem(0).value].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|9|true|1|7");
}

#[test]
fn svg_filter_primitive_results_track_attribute_changes() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        "<!doctype html><body><svg><filter><feOffset/><feBlend/></filter></svg>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [offset, blend] = document.querySelectorAll('feOffset, feBlend');
  const refs = [offset.result, blend.result];
  const out = [refs[0] !== refs[1]];
  for (const [i, node] of [offset, blend].entries()) {
    node.setAttribute('result', 'first');
    out.push(refs[i].baseVal);
    refs[i].baseVal = 'second';
    out.push(node.getAttribute('result'));
  }
  return out.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|first|second|first|second");
}

#[test]
fn borrowed_svg_image_aspect_ratio_getter_keeps_its_original_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        "<!doctype html><body><svg><image/></svg>",
    );
    let result = vm.eval(
        r#"
(() => {
  const image = document.querySelector('image');
  const get = Object.getOwnPropertyDescriptor(SVGImageElement.prototype, 'preserveAspectRatio').get;
  const saved = get.call(image);
  image.setAttribute('preserveAspectRatio', 'none');
  const same = get.call(image) === saved;
  const none = saved.baseVal.align === SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_NONE;
  image.removeAttribute('preserveAspectRatio');
  return [same, none, saved.baseVal.align === SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMIDYMID].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "true|true|true");
}

#[test]
fn svg_rect_setters_round_to_float_and_reject_non_finite_values() {
    let mut vm = new_parsed_test_vm("https://svg.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  const rect = root.createSVGRect();
  rect.x = 1 / 3;
  rect.width = 4;
  const log = [rect.x === Math.fround(1 / 3), rect.height === 0];
  try { rect.width = Infinity; } catch (e) { log.push(e.name); }
  log.push(rect.width, root.createSVGRect().x === 0);
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|TypeError|4|true");
}
