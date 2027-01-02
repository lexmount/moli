use super::*;

#[test]
fn blend_mode_reflects_reentrant_attribute_changes_during_numeric_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://svg-blend-mode-reentrant-write.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const blend = document.createElementNS('http://www.w3.org/2000/svg', 'feBlend');
  const mode = blend.mode;
  let intermediate;
  mode.baseVal = {
    valueOf() {
      blend.setAttribute('mode', 'screen');
      intermediate = mode.animVal === blend.SVG_FEBLEND_MODE_SCREEN;
      return blend.SVG_FEBLEND_MODE_MULTIPLY;
    },
  };
  return [
    intermediate, blend.getAttribute('mode'), mode === blend.mode,
    mode.baseVal === blend.SVG_FEBLEND_MODE_MULTIPLY, mode.animVal === mode.baseVal,
  ].join('|');
})()
"#,
        )
        .expect("observe reentrant SVG blend mode changes during coercion");
    assert_eq!(result, "true|multiply|true|true|true");
}

#[test]
fn svg_filter_interfaces_preserve_native_inheritance_and_realm_contracts() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-interfaces.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    assert_eq!(vm.eval(r#"(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const ns = 'http://www.w3.org/2000/svg';
  const child = document.getElementById('child').contentWindow;
  const detached = document.implementation.createHTMLDocument('');
  const xml = new DOMParser().parseFromString('<svg xmlns="' + ns + '"/>', 'image/svg+xml');
  for (const [name, parentName] of [["SVGFEComponentTransferElement","SVGElement"],["SVGFEFloodElement","SVGElement"],["SVGFEImageElement","SVGElement"],["SVGFEMergeElement","SVGElement"],["SVGFEMergeNodeElement","SVGElement"],["SVGFETileElement","SVGElement"]]) {
    for (const w of [window, child]) {
      const C = w[name], parent = w[parentName];
      assert(typeof C === 'function' && C.name === name, name + ' exposed');
      assert(Object.getPrototypeOf(C.prototype) === parent.prototype, name + ' prototype inheritance');
      assert(Object.getPrototypeOf(C) === parent, name + ' interface inheritance');
      let error;
      try { new C(); } catch (caught) { error = caught; }
      assert(error instanceof w.TypeError, name + ' illegal constructor realm');
    }
  }
  const nodeType = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
  for (const [tag, name] of [["feComponentTransfer","SVGFEComponentTransferElement"],["feFlood","SVGFEFloodElement"],["feImage","SVGFEImageElement"],["feMerge","SVGFEMergeElement"],["feMergeNode","SVGFEMergeNodeElement"],["feTile","SVGFETileElement"]]) {
    for (const [doc, w] of [[document, window], [child.document, child], [detached, window], [xml, window]]) {
      const element = doc.createElementNS(ns, tag), C = w[name];
      assert(element instanceof C && element instanceof w.SVGElement && element instanceof w.Node, tag + ' native factory brand');
      assert(Object.getPrototypeOf(element) === C.prototype && element.constructor === C, tag + ' factory prototype');
      assert(Object.prototype.toString.call(element) === '[object ' + name + ']', tag + ' native tag');
      assert(element.cloneNode(false) instanceof C, tag + ' cloned brand');
      assert(doc.importNode(element, false) instanceof C, tag + ' imported brand');
      element.setAttribute('data-test', 'value');
      assert(element.getAttribute('data-test') === 'value' && nodeType.call(element) === 1, tag + ' inherited DOM behavior');
      for (const receiver of [Object.create(element), new Proxy(element, {})]) {
        let error;
        try { nodeType.call(receiver); } catch (caught) { error = caught; }
        assert(error instanceof TypeError, tag + ' rejects forged native identity');
      }
      assert(!(doc.createElement(tag) instanceof C), tag + ' namespace-sensitive factory');
    }
    const parsed = new DOMParser().parseFromString('<svg xmlns="' + ns + '"><' + tag + '/></svg>', 'image/svg+xml');
    assert(parsed.documentElement.firstElementChild instanceof window[name], tag + ' parsed XML brand');
  }
  return true;
})()"#).unwrap(), "true");
}

#[test]
fn svg_filter_and_marker_getters_validate_native_receivers() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-filter-marker-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_filter_marker_receivers.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "1872");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_filter_and_marker_getters_preserve_identity_without_a_prototype() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-marker-borrowed.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      globalThis.childWindow = document.querySelector('iframe').contentWindow;
      globalThis.foreignFilter = childWindow.document.createElementNS('http://www.w3.org/2000/svg', 'filter');
      globalThis.foreignMarker = childWindow.document.createElementNS('http://www.w3.org/2000/svg', 'marker');
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      for (const [name, element, properties] of [
        ['SVGFilterElement', foreignFilter, ['x','y','width','height','filterUnits','primitiveUnits']],
        ['SVGMarkerElement', foreignMarker, ['refX','refY','markerWidth','markerHeight','markerUnits','orientType','orientAngle']],
      ]) {
        let traps = 0;
        const author = new Proxy(element, {get() {traps++;throw 42;}, getPrototypeOf() {traps++;throw 42;}});
        const revoked = Proxy.revocable(element, {}); revoked.revoke();
        for (const property of properties) {
          const getter = Object.getOwnPropertyDescriptor(window[name].prototype, property).get;
          const prototype = Object.getPrototypeOf(element);
          Object.setPrototypeOf(element, null);
          const value = getter.call(element);
          Object.setPrototypeOf(element, prototype);
          if (value !== element[property] || value !== getter.call(element) ||
              Object.getPrototypeOf(value) !== childWindow[value.constructor.name].prototype) {
            throw Error(name + '.' + property + ' borrowed getter state/realm');
          }
          for (const receiver of [author, revoked.proxy, Object.create(element)]) {
            let error;
            try {getter.call(receiver);} catch (caught) {error = caught;}
            if (!(error instanceof TypeError) || traps !== 0) throw Error(property + ' author proxy accepted');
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
fn svg_filter_members_preserve_receiver_state_and_realm() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-proxies.test/");
    vm.eval(r#"document.body.innerHTML = '<iframe id=child></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        globalThis.foreignBlend = childWindow.document.createElementNS('http://www.w3.org/2000/svg', 'feBlend');
        globalThis.foreignInput = foreignBlend.in1;"#).unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const descriptor = (prototype, name) => Object.getOwnPropertyDescriptor(prototype, name);
        for (const name of ['in1','in2','result']) {
          const getter = descriptor(SVGFEBlendElement.prototype, name).get;
          const value = getter.call(foreignBlend);
          const C = childWindow.SVGAnimatedString;
          if (value !== foreignBlend[name] || Object.getPrototypeOf(value) !== C.prototype) throw Error(name + ' native state/realm');
        }
        const base = descriptor(SVGAnimatedString.prototype, 'baseVal'), anim = descriptor(SVGAnimatedString.prototype, 'animVal');
        base.set.call(foreignInput, 'native\ud83d\ude00value');
        if (base.get.call(foreignInput) !== 'native\ud83d\ude00value' || anim.get.call(foreignInput) !== 'native\ud83d\ude00value' || foreignBlend.getAttribute('in') !== 'native\ud83d\ude00value') throw Error('borrowed string getter');
        // The borrowed setter must use the same DOMString conversion as a direct write.
        foreignBlend.in2.baseVal = 'native\ud800value';
        base.set.call(foreignInput, 'native\ud800value');
        if (base.get.call(foreignInput) !== foreignBlend.in2.baseVal ||
            foreignBlend.getAttribute('in') !== foreignBlend.getAttribute('in2')) throw Error('native conversion mismatch');
        foreignBlend.setAttribute('in','SourceGraphic');
        if (anim.get.call(foreignInput) !== 'SourceGraphic') throw Error('attribute edit');
        let traps = 0, conversions = 0, error;
        const author = new Proxy(foreignInput, {get() {traps++;throw 42;}});
        try {base.set.call(author, {toString() {conversions++;return 'bad';}});} catch (caught) {error = caught;}
        if (!(error instanceof TypeError) || traps !== 0 || conversions !== 0) throw Error('author proxy brand/order');
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn svg_filter_property_getters_and_windowless_writeback_use_native_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-properties.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_filter_property_receivers.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "3078");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_filter_property_getters_preserve_identity_without_a_prototype() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-filter-property-borrowed.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      globalThis.childWindow = document.querySelector('iframe').contentWindow;
      globalThis.definitions = [
        ['feFuncR', 'SVGComponentTransferFunctionElement', ['type']],
        ['feBlend', 'SVGFEBlendElement', ['mode']],
        ['feColorMatrix', 'SVGFEColorMatrixElement', ['type']],
        ['feComposite', 'SVGFECompositeElement', ['operator']],
        ['feConvolveMatrix', 'SVGFEConvolveMatrixElement', ['orderX','orderY','targetX','targetY','edgeMode','preserveAlpha']],
        ['feDisplacementMap', 'SVGFEDisplacementMapElement', ['xChannelSelector','yChannelSelector']],
        ['feMorphology', 'SVGFEMorphologyElement', ['operator']],
        ['feTurbulence', 'SVGFETurbulenceElement', ['numOctaves','stitchTiles','type']],
      ];
      for (const [tag] of definitions) {
        globalThis[tag] = childWindow.document.createElementNS('http://www.w3.org/2000/svg', tag);
      }
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      for (const [tag, name, properties] of definitions) {
        const element = globalThis[tag];
        let traps = 0;
        const author = new Proxy(element, {get() {traps++;throw 42;}, getPrototypeOf() {traps++;throw 42;}});
        const revoked = Proxy.revocable(element, {}); revoked.revoke();
        for (const property of properties) {
          const getter = Object.getOwnPropertyDescriptor(window[name].prototype, property).get;
          const prototype = Object.getPrototypeOf(element);
          Object.setPrototypeOf(element, null);
          const value = getter.call(element);
          Object.setPrototypeOf(element, prototype);
          if (value !== element[property] || value !== getter.call(element) ||
              Object.getPrototypeOf(value) !== childWindow[value.constructor.name].prototype) {
            throw Error(name + '.' + property + ' borrowed getter state/realm');
          }
          for (const receiver of [author, revoked.proxy, Object.create(element)]) {
            let error;
            try {getter.call(receiver);} catch (caught) {error = caught;}
            if (!(error instanceof TypeError) || traps !== 0) throw Error(property + ' author proxy accepted');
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
fn svg_filter_set_std_deviation_uses_native_receivers_and_float_arguments() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-std-deviation.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_filter_std_deviation.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "804");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_filter_set_std_deviation_updates_retained_isolated_world_numbers() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-filter-deviation-worlds.test/");
    vm.eval(
        r#"
      globalThis.filters = ['feGaussianBlur', 'feDropShadow'].map(tag => {
        const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
        element.id = tag; document.body.appendChild(element);
        return {element, x: element.stdDeviationX, y: element.stdDeviationY};
      });
    "#,
    )
    .unwrap();
    let isolated = vm
        .create_isolated_world("svg-filter-deviation", false)
        .unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated,
            r#"
      globalThis.filters = ['feGaussianBlur', 'feDropShadow'].map(tag => {
        const element = document.getElementById(tag);
        const x = element.stdDeviationX, y = element.stdDeviationY;
        element.setStdDeviation(2.5, 3.25);
        return {element, x, y};
      });
      filters.every(({element, x, y}) => x.baseVal === 2.5 && y.baseVal === 3.25 &&
        x === element.stdDeviationX && y === element.stdDeviationY);
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"
      filters.every(({element, x, y}) => {
        if (x.baseVal !== 2.5 || y.animVal !== 3.25) return false;
        element.setStdDeviation(4.5, 5.25);
        return x.baseVal === 4.5 && y.baseVal === 5.25;
      });
    "#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated,
            r#"
      filters.every(({element, x, y}) => x.baseVal === 4.5 && y.animVal === 5.25 &&
        x === element.stdDeviationX && y === element.stdDeviationY);
    "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn svg_filter_strings_survive_frame_removal() {
    let mut vm = new_parsed_test_vm(
        "https://svg-filter-strings-survive-frame-removal.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const blend = child.document.createElementNS("http://www.w3.org/2000/svg", "feBlend");
                const first = blend.in1, second = blend.in2, output = blend.result;
                check(first !== second && first !== output && second !== output, "distinct wrappers");
                document.querySelector("iframe").remove();
                first.baseVal = "source";
                second.baseVal = "backdrop";
                output.baseVal = "composite";
                for (const [name, value, expected] of [
                    ["in", first, "source"], ["in2", second, "backdrop"], ["result", output, "composite"],
                ]) {
                    check(blend.getAttribute(name) === expected, name + " attribute");
                    check(value.animVal === expected, name + " animated value");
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
fn svg_filter_enumerations_are_independent_after_cloning() {
    let mut vm = new_parsed_test_vm(
        "https://svg-filter-enumerations-are-independent.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ns = 'http://www.w3.org/2000/svg';
  const result = [];
  for (const tag of ['feConvolveMatrix', 'feGaussianBlur']) {
    const primitive = document.createElementNS(ns, tag);
    primitive.setAttribute('edgeMode', 'wrap');
    const original = primitive.edgeMode;
    const clone = primitive.cloneNode();
    const copied = clone.edgeMode;
    result.push(original !== copied, copied.baseVal);
    clone.setAttribute('edgeMode', 'duplicate');
    result.push(original.baseVal, copied.animVal);
    primitive.removeAttribute('edgeMode');
    result.push(original.animVal, copied.baseVal);
  }
  return result.join('|');
})()
"#,
        )
        .expect("separate cloned filter enumeration values from their source");
    assert_eq!(result, "true|2|2|1|1|1|true|2|2|1|3|1");
}

#[test]
fn svg_filter_io_strings_are_live_and_specific_to_the_primitive() {
    let mut vm = new_storage_html_test_vm("https://filter-io-attributes.test/");
    let result = vm.eval(r##"
        (() => {
            const double = ['Blend','Composite','DisplacementMap'];
            const single = ['ColorMatrix','ConvolveMatrix','DiffuseLighting','DropShadow','GaussianBlur','Morphology','Offset','SpecularLighting'];
            for (const kind of [...double,...single,'Turbulence']) {
              const node = document.createElementNS('http://www.w3.org/2000/svg', 'fe'+kind);
              for (const [member,attr] of [['result','result'],['in1','in'],['in2','in2']]) {
                const expected = member === 'result' || (member === 'in1' ? kind !== 'Turbulence' : double.includes(kind));
                const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node),member);
                if (!!desc !== expected) return kind + member;
                if (!expected) continue;
                const value = node[member];
                if (!(value instanceof SVGAnimatedString) || value.baseVal !== '') return 'initial';
                value.baseVal = member;
                if (node.getAttribute(attr) !== member) return attr;
                node.setAttribute(attr,'updated');
                if (node[member] !== value || value.animVal !== 'updated') return 'live';
                try { desc.get.call(document.body); return 'receiver'; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_std_deviation_pair_is_live_across_attribute_removal() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        "<!doctype html><body><svg><filter><feGaussianBlur/></filter></svg>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const blur = document.querySelector('feGaussianBlur');
  const x = blur.stdDeviationX;
  const y = blur.stdDeviationY;
  blur.setStdDeviation(3, 7);
  const values = [x.baseVal, y.baseVal];
  blur.setAttribute('stdDeviation', '5');
  values.push(x.baseVal, y.baseVal);
  blur.removeAttribute('stdDeviation');
  return [...values, x.baseVal, y.baseVal].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "3|7|5|5|0|0");
}

#[test]
fn svg_blend_mode_rejects_unknown_values_without_resetting_the_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://svg.test/",
        "<!doctype html><body><svg><filter><feBlend/></filter></svg>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const blend = document.querySelector('feBlend');
  const mode = blend.mode;
  mode.baseVal = SVGFEBlendElement.SVG_FEBLEND_MODE_MULTIPLY;
  let failed = false;
  try { mode.baseVal = 0; } catch (error) { failed = error instanceof TypeError; }
  const previous = blend.getAttribute('mode');
  blend.removeAttribute('mode');
  return [failed, previous === 'multiply', mode === blend.mode,
          mode.baseVal === SVGFEBlendElement.SVG_FEBLEND_MODE_NORMAL].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true|true");
}
