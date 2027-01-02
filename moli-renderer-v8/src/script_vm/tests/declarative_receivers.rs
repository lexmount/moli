use super::*;

#[test]
fn event_target_methods_accept_window_shells_and_nodes_with_interceptors() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      const popup = open('about:blank');
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {addEventListener: add, removeEventListener: remove, dispatchEvent: dispatch} =
            realm.EventTarget.prototype;
        const doc = other.document;
        const parsed = new other.DOMParser().parseFromString('<form><select></select></form>', 'text/html');
        const select = doc.createElement('select');
        for (const target of [popup, doc, doc.createElement('form'), select, select.cloneNode(),
                              parsed, parsed.querySelector('form'), parsed.querySelector('select')]) {
          check(realm, target, add);
          check(realm, target, remove);
          check(realm, target, dispatch);
          let calls = 0;
          function record(e) {
            assert(this === target && e.target === target && e.currentTarget === target, 'listener identity');
            ++calls;
          }
          add.call(target, 'check', record);
          dispatch.call(target, new other.Event('check'));
          remove.call(target, 'check', record);
          dispatch.call(target, new other.Event('check'));
          assert(calls === 1, 'borrowed EventTarget operations');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

fn receiver_test_vm() -> crate::runtime::PageVmTaskExecutorTestHarness {
    let mut vm = new_storage_page_task_executor_test_vm("https://declarative-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("declarative_receivers.js")).unwrap();
    vm
}

#[test]
fn node_constructors_publish_native_wrappers_without_calling_public_factories() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {child, assert} = receiverChecks;
        const type = Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get;
        const owner = Object.getOwnPropertyDescriptor(Node.prototype, 'ownerDocument').get;
        const data = Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data').get;
        let reads = 0;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const doc = realm.document;
          for (const method of ['createTextNode', 'createComment', 'createDocumentFragment']) {
            Object.defineProperty(doc, method, {get() { ++reads; return () => 0; }});
          }
          for (const [name, kind] of [['Text', 3], ['Comment', 8], ['DocumentFragment', 11], ['Document', 9]]) {
            const Ctor = realm[name];
            const node = Reflect.construct(Ctor, ['x\ud800'], other[name]);
            assert(Object.getPrototypeOf(node) === other[name].prototype, name + ' new.target');
            assert(type.call(node) === kind, name + ' native receiver');
            assert(owner.call(node) === (kind === 9 ? null : doc), name + ' constructor realm');
            if (kind === 3 || kind === 8) assert(data.call(node) === 'x\ud800', name + ' UTF-16');
            class Derived extends Ctor {}
            const derived = new Derived();
            assert(derived instanceof Derived && type.call(derived) === kind, name + ' subclass');
          }
          for (const Ctor of [realm.Text, realm.Comment]) {
            const sentinel = {};
            let error;
            try {
              new Ctor({toString() {
                assert(type.call(new Ctor('inner')) > 0, 'nested construction');
                throw sentinel;
              }});
            } catch (e) { error = e; }
            assert(error === sentinel, 'preserve conversion exception');
          }
        }
        assert(reads === 0, 'constructor consulted an author factory');
      })()"#,
    )
    .unwrap();
}

#[test]
fn node_constructor_preserves_new_target_and_document_when_conversion_detaches_the_frame() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
          const {child, assert} = receiverChecks;
          const ctor = child.Text;
          const documentAtEntry = child.document;
          const prototype = {};
          let reads = 0;
          const target = new Proxy(function() {}, {
            get(obj, key, receiver) {
              if (key === 'prototype') { ++reads; return prototype; }
              return Reflect.get(obj, key, receiver);
            }
          });
          const node = Reflect.construct(ctor, [{toString() {
            document.querySelector('iframe').remove();
            return 'retained';
          }}], target);
          const get = (C, key) => Object.getOwnPropertyDescriptor(C.prototype, key).get.call(node);
          assert(reads === 1 && Object.getPrototypeOf(node) === prototype, 'new.target prototype');
          assert(get(Node, 'ownerDocument') === documentAtEntry, 'constructor document');
          assert(get(CharacterData, 'data') === 'retained', 'native state');
        })()"#,
    )
    .unwrap();
}

#[test]
fn html_constructor_fallback_has_no_platform_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {assert} = receiverChecks;
        class Example extends HTMLElement {}
        customElements.define('unbranded-example', Example);
        Object.setPrototypeOf(Example.prototype, null);
        const value = new Example();
        assert(Object.getPrototypeOf(value) === Example.prototype, 'custom prototype');
        let converted = false;
        const argument = {toString() { converted = true; return 'x'; }};
        for (const method of [Node.prototype.cloneNode, Element.prototype.getAttribute,
                              HTMLElement.prototype.click, EventTarget.prototype.addEventListener]) {
          let error;
          try { method.call(value, argument, null); } catch (e) { error = e; }
          assert(error instanceof TypeError && error.message === 'Illegal invocation',
                 method.name + ' accepted a provisional receiver');
        }
        assert(!converted, 'receiver check must precede conversion');
      })()"#,
    )
    .unwrap();
}

#[test]
fn window_node_members_accept_live_detached_and_reparented_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const doc = other.document.implementation.createHTMLDocument('');
        const parsed = new other.DOMParser().parseFromString('<select><option>A</option></select>', 'text/html');
        const nodeType = Object.getOwnPropertyDescriptor(realm.Node.prototype, 'nodeType').get;
        const parent = Object.getOwnPropertyDescriptor(realm.Node.prototype, 'parentNode').get;
        const text = doc.createTextNode('abc');
        const fragment = doc.createDocumentFragment();
        const attr = parsed.querySelector('select').setAttributeNode(doc.createAttribute('title'));
        assert(attr === null, 'new attribute');
        fragment.append(text);
        const title = parsed.querySelector('select').getAttributeNode('title');
        for (const node of [other.document, doc, doc.doctype, text, title, fragment,
                            parsed, parsed.querySelector('select'), parsed.querySelector('option').cloneNode()]) {
          getters(realm, 'Node', node, ['nodeType', 'nodeName', 'ownerDocument']);
          for (const name of ['contains', 'isSameNode', 'isEqualNode', 'compareDocumentPosition']) {
            const member = realm.Node.prototype[name];
            assert(member.call(node, node) === (name === 'compareDocumentPosition' ? 0 : true), name + ' self');
            let error;
            try { member.call(node, Object.create(node)); } catch (e) { error = e; }
            assert(error instanceof realm.TypeError, name + ' checks distinct argument');
          }
        }
        getters(realm, 'DocumentType', doc.doctype, ['name']);
        getters(realm, 'Attr', title, ['name', 'value']);
        const value = Object.getOwnPropertyDescriptor(realm.Node.prototype, 'nodeValue');
        check(realm, title, value.set);
        const element = title.ownerElement;
        Object.setPrototypeOf(title, realm.Element.prototype);
        assert(nodeType.call(title) === 2, 'Attr with altered prototype');
        value.set.call(title, 'attached');
        assert(element.getAttribute('title') === 'attached', 'live attribute state');
        element.removeAttribute('title');
        Object.setPrototypeOf(title, null);
        value.set.call(title, 'detached');
        assert(value.get.call(title) === 'detached' && !element.hasAttribute('title'),
               'detached attribute state');
        const forged = other.document.createElement('div');
        Object.setPrototypeOf(forged, realm.Attr.prototype);
        forged.__moliAttrState = {localName: 'title', value: 'fake'};
        assert(nodeType.call(forged) === 1 && value.get.call(forged) === null,
               'public properties cannot supply an Attr backing');
        getters(realm, 'CharacterData', text, ['length']);
        getters(realm, 'Text', text, ['wholeText']);
        check(realm, fragment, realm.DocumentFragment.prototype.getElementById);
        other.document.adoptNode(fragment);
        Object.setPrototypeOf(text, null);
        assert(nodeType.call(text) === 3 && parent.call(text) === fragment, 'adopted Text');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

fn finish_receiver_checks(vm: &mut crate::runtime::PageVmTaskExecutorTestHarness) {
    vm.eval("receiverChecks.finish()").unwrap();
    vm.eval("0").unwrap();
    assert_eq!(vm.eval("receiverChecks.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(receiverChecks.failures)").unwrap(),
        "[]"
    );
}

#[test]
fn window_style_sheets_and_media_queries_accept_borrowed_members() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const doc = other.document;
        const style = doc.createElement('style');
        style.textContent = 'div { color: red; }';
        doc.head.append(style);
        const sheet = style.sheet;
        getters(realm, 'StyleSheetList', doc.styleSheets, ['length']);
        getters(realm, 'StyleSheet', sheet, ['type', 'title']);
        getters(realm, 'CSSStyleSheet', sheet, ['cssRules']);
        getters(realm, 'CSSStyleRule', sheet.cssRules[0], ['selectorText']);
        const nested = new other.CSSStyleSheet();
        nested.replaceSync('@media screen { div { color: red; } }');
        const group = nested.cssRules[0];
        getters(realm, 'CSSGroupingRule', group, ['cssRules']);
        getters(realm, 'CSSConditionRule', group, ['conditionText']);
        getters(realm, 'StyleSheet', nested, ['disabled', 'href']);
        getters(realm, 'CSSStyleDeclaration', group.cssRules[0].style, ['parentRule']);
        getters(realm, 'CSSRule', group.cssRules[0], ['type', 'parentRule', 'parentStyleSheet', 'cssText']);
        check(realm, group.cssRules[0], Object.getOwnPropertyDescriptor(realm.CSSRule.prototype, 'cssText').set);
        getters(realm, 'MediaQueryList', other.matchMedia('screen'), ['matches', 'media']);
        const insert = realm.CSSStyleSheet.prototype.insertRule;
        const rules = sheet.cssRules;
        check(realm, sheet, insert);
        Object.setPrototypeOf(sheet, null);
        assert(insert.call(sheet, 'span {}', 1) === 1 && rules.length === 2, 'live sheet');
        style.remove();
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_signatures_do_not_expose_worker_only_interfaces() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
          const {child, assert} = receiverChecks;
          for (const realm of [window, child]) {
            for (const name of ['WorkerGlobalScope', 'WorkerNavigator', 'FileReaderSync',
                                'FileSystemSyncAccessHandle', 'ExtendableEvent', 'FetchEvent']) {
              assert(!(name in realm), name + ' must stay worker-only');
            }
          }
        })()"#,
    )
    .unwrap();
}

#[test]
fn window_svg_values_support_created_and_attribute_backed_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const ns = 'http://www.w3.org/2000/svg';
        const svg = other.document.createElementNS(ns, 'svg');
        svg.setAttribute("width", "10");
        const transform = svg.createSVGTransform();
        const matrix = transform.matrix;
        const rect = svg.createSVGRect();
        const angle = svg.createSVGAngle();
        getters(realm, 'SVGTransform', transform, ['type', 'angle']);
        getters(realm, 'SVGMatrix', matrix, ['a', 'd']);
        getters(realm, 'SVGRect', rect, ['x', 'height']);
        getters(realm, 'SVGAngle', angle, ['value', 'unitType']);
        getters(realm, 'SVGAnimatedString', svg.className, ['baseVal']);
        getters(realm, 'SVGAnimatedRect', svg.viewBox, ['baseVal']);
        const {get, set} = Object.getOwnPropertyDescriptor(realm.SVGLength.prototype, 'value');
        for (const length of [svg.createSVGLength(), svg.width.baseVal]) {
          check(realm, length, get);
          check(realm, length, set);
          Object.setPrototypeOf(length, null);
          set.call(length, 25);
          assert(get.call(length) === 25, 'SVG length');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_svg_mixins_validate_geometry_and_filter_owners() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const create = tag => other.document.createElementNS('http://www.w3.org/2000/svg', tag);
        for (const tag of ['polygon', 'polyline']) {
          const element = create(tag);
          getters(realm, 'SVG' + (tag === 'polygon' ? 'Polygon' : 'Polyline') + 'Element', element,
                  ['points', 'animatedPoints']);
        }
        for (const tag of ['svg', 'symbol', 'marker', 'pattern', 'view']) {
          const target = create(tag);
          const name = tag === 'svg' ? 'SVG' : tag[0].toUpperCase() + tag.slice(1);
          getters(realm, 'SVG' + name + 'Element', target, ['viewBox', 'preserveAspectRatio']);
        }
        getters(realm, 'SVGForeignObjectElement', create('foreignObject'), ['x', 'height']);
        getters(realm, 'SVGImageElement', create('image'), ['width']);
        getters(realm, 'SVGUseElement', create('use'), ['y']);
        for (const kind of ['Blend', 'ColorMatrix', 'ComponentTransfer', 'Composite', 'ConvolveMatrix',
                            'DiffuseLighting', 'DisplacementMap', 'DropShadow', 'Flood', 'GaussianBlur',
                            'Image', 'Merge', 'Morphology', 'Offset', 'SpecularLighting', 'Tile', 'Turbulence']) {
          getters(realm, 'SVGFE' + kind + 'Element', create('fe' + kind), ['x', 'result']);
        }
        getters(realm, 'SVGComponentTransferFunctionElement', create('feFuncR'), ['slope']);
        getters(realm, 'SVGFEDistantLightElement', create('feDistantLight'), ['azimuth']);
        getters(realm, 'SVGFEPointLightElement', create('fePointLight'), ['x']);
        getters(realm, 'SVGFESpotLightElement', create('feSpotLight'), ['x']);
        getters(realm, 'SVGStopElement', create('stop'), ['offset']);
        const getter = Object.getOwnPropertyDescriptor(realm.SVGFEFloodElement.prototype, 'result').get;
        const flood = create('feFlood');
        const result = flood.result;
        Object.setPrototypeOf(flood, null);
        assert(getter.call(flood) === result, 'detached filter');
        let error;
        try { getter.call(create('feTile')); } catch (e) { error = e; }
        assert(error instanceof realm.TypeError, 'other filter type');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_svg_members_accept_live_and_parsed_native_descendants() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const ns = 'http://www.w3.org/2000/svg';
        const doc = new other.DOMParser().parseFromString(
          '<svg xmlns="' + ns + '"><rect width="13"/><linearGradient/></svg>', 'image/svg+xml');
        for (const svg of [doc.documentElement, other.document.createElementNS(ns, 'svg')]) {
          const create = realm.SVGSVGElement.prototype.createSVGLength;
          check(realm, svg, create);
          assert(create.call(svg).value === 0, 'new SVG length');
        }
        const rect = doc.querySelector('rect');
        const gradient = doc.querySelector('linearGradient');
        getters(realm, 'SVGElement', rect, ['className', 'ownerSVGElement']);
        getters(realm, 'SVGGraphicsElement', rect, ['transform', 'requiredExtensions', 'systemLanguage']);
        const text = other.document.createElementNS(ns, 'text');
        getters(realm, 'SVGTextContentElement', text, ['textLength', 'lengthAdjust']);
        getters(realm, 'SVGRectElement', rect, ['width', 'height']);
        getters(realm, 'SVGGradientElement', gradient, ['gradientTransform']);
        getters(realm, 'SVGGeometryElement', rect, ['pathLength']);
        getters(realm, 'SVGTextPositioningElement', text, ['x']);
        getters(realm, 'SVGLinearGradientElement', gradient, ['x1']);
        const read = Object.getOwnPropertyDescriptor(realm.SVGRectElement.prototype, 'width').get;
        const width = rect.width;
        Object.setPrototypeOf(rect, null);
        assert(read.call(rect) === width && width.baseVal.value === 13, 'live SVG width');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_signatures_accept_cross_realm_factories_before_and_after_prototype_changes() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const rect = other.document.createElementNS('http://www.w3.org/2000/svg', 'rect');
        getters(realm, 'SVGAnimatedLength', rect.x, ['baseVal', 'animVal']);
        getters(realm, 'PluginArray', other.navigator.plugins, ['length']);
        getters(realm, 'History', other.history, ['length']);
        const parser = new other.DOMParser();
        const parse = realm.DOMParser.prototype.parseFromString;
        check(realm, parser, parse);
        Object.setPrototypeOf(parser, null);
        const doc = parse.call(parser, '<i>outside</i>', 'text/html');
        assert(doc.body.textContent === 'outside', 'parse with a detached prototype');

        const region = new other.VTTRegion();
        const width = Object.getOwnPropertyDescriptor(realm.VTTRegion.prototype, 'width');
        check(realm, region, width.set);
        Object.setPrototypeOf(region, null);
        width.set.call(region, 42);
        assert(width.get.call(region) === 42, 're-read the native region');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_member_access_rejects_proxies_before_converting_arguments() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const frameElement = Object.getOwnPropertyDescriptor(realm, 'frameElement').get;
        const scheduler = Object.getOwnPropertyDescriptor(realm, 'scheduler').get;
        const borrowed = scheduler.call(other);
        assert(borrowed === other.scheduler && borrowed !== realm.scheduler, 'scheduler per Window');
        assert(Object.getPrototypeOf(borrowed) === other.Scheduler.prototype, 'scheduler realm');
        for (const fn of [realm.clearTimeout, realm.captureEvents, realm.matchMedia, frameElement, scheduler]) {
          check(realm, other, fn);
        }
        const windowGetter = Object.getOwnPropertyDescriptor(realm, 'window').get;
        assert(windowGetter.call(other) === other, 'borrowed Window identity');
        for (const value of [{}, Object.create(other), new Proxy(other, {})]) {
          let error;
          try { windowGetter.call(value); } catch (e) { error = e; }
          assert(error instanceof realm.TypeError, 'unforgeable Window receiver');
        }
        for (const key of ['self', 'parent', 'top', 'frames', 'length', 'closed', 'opener',
                           'credentialless', 'crossOriginIsolated',
                           'innerWidth', 'innerHeight', 'outerWidth', 'outerHeight',
                           'devicePixelRatio', 'scrollX', 'scrollY', 'name', 'status']) {
          const {get, set} = Object.getOwnPropertyDescriptor(realm, key);
          check(realm, other, get);
          if (set) check(realm, other, set);
          assert(get.call(other) === other[key], 'borrowed ' + key);
        }
        check(realm, other, realm.focus);
        check(realm, other, realm.blur);
        check(realm, other, realm.createImageBitmap, true);
        assert(realm.captureEvents.call(other) === undefined, 'borrowed Window method');
        assert(frameElement.call(other) === other.frameElement, 'borrowed Window getter');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn typed_values_keep_channel_and_numeric_identity_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {child, assert, check} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === child ? window : child;
          const channel = Object.getOwnPropertyDescriptor(realm.CSSRGB.prototype, 'r');
          const alpha = Object.getOwnPropertyDescriptor(realm.CSSRGB.prototype, 'alpha');
          const number = Object.getOwnPropertyDescriptor(realm.CSSUnitValue.prototype, 'value');
          const unit = new other.CSSUnitValue(8, 'number');
          const rgb = Reflect.construct(other.CSSRGB, [unit, 2, 3, 0.5], other.DOMRect);
          const hsl = new other.CSSHSL(other.CSS.deg(1), other.CSS.percent(2), other.CSS.percent(3));
          check(realm, rgb, channel.get);
          check(realm, rgb, channel.set);
          check(realm, unit, number.get);
          check(realm, unit, number.set);
          Object.setPrototypeOf(rgb, null);
          Object.setPrototypeOf(hsl, realm.CSSRGB.prototype);
          Object.freeze(rgb);
          const last = alpha.get.call(rgb);
          assert(channel.get.call(rgb) === unit, 'first channel');
          let conversions = 0;
          try {
            channel.set.call(hsl, {toString() { ++conversions; return 'none'; }});
            throw Error('sibling accepted');
          } catch (e) { assert(e instanceof realm.TypeError, 'sibling receiver'); }
          assert(conversions === 0, 'sibling converted an argument');
          channel.set.call(rgb, realm.CSS.number(5));
          assert(number.get.call(channel.get.call(rgb)) === 5, 'replaced channel');
          assert(alpha.get.call(rgb) === last, 'overlapping channels');
          const calc = new other.CSSMathSum(other.CSS.px(2), realm.CSS.px(3));
          assert(calc.values.length === 2 && calc.values[1].value === 3, 'math values');
          const transform = new other.CSSTranslate(calc, realm.CSS.px(4));
          assert(transform.x === calc && transform.y.value === 4, 'transform values');
          const none = new realm.CSSKeywordValue('none');
          const perspective = new other.CSSPerspective(none);
          assert(String(new realm.CSSTransformValue([perspective])) === 'perspective(none)', 'keyword operand');
          const thrown = new Error();
          try {
            new other.CSSUnitValue({ valueOf(){ throw thrown; } }, 'px');
            throw Error('conversion succeeded');
          } catch (e) { assert(e === thrown, 'conversion error lost'); }
          assert(number.get.call(unit) === 8, 'failed construction changed receiver');
        }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn style_source_field_distinguishes_rules_and_computed_styles_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const sheet = new other.CSSStyleSheet();
          sheet.replaceSync('span { color: red; } @font-face {font-family: Test;src:local(Test)} @page {margin: 1px}');
          const [rule, face, page] = sheet.cssRules;
          const el = other.document.body.appendChild(other.document.createElement('span'));
          el.style.color = 'blue';
          const computed = other.getComputedStyle(el);
          const base = realm.CSSStyleDeclaration.prototype;
          const parent = Object.getOwnPropertyDescriptor(base, 'parentRule').get;
          const color = Object.getOwnPropertyDescriptor(realm.CSSStyleProperties.prototype, 'color');
          for (const source of [rule, face, page]) {
            const style = source.style;
            check(realm, style, parent);
            assert(parent.call(style) === source, 'lost style rule');
            assert(base.item.call(style, 0).length > 0, 'missing style rule declaration');
          }
          for (const style of [computed, el.style, rule.style]) {
            check(realm, style, color.get);
            check(realm, style, color.set);
          }
          assert(parent.call(computed) === null && parent.call(el.style) === null, 'spurious parent');
          assert(color.get.call(computed) === 'rgb(0, 0, 255)', 'computed color');
          Object.setPrototypeOf(rule.style, null);
          color.set.call(rule.style, 'green');
          assert(color.get.call(rule.style) === 'green' && color.get.call(el.style) === 'blue', 'style aliasing');
          for (const bad of [face.style, page.style, el.dataset, el.classList]) {
            try { color.get.call(bad); throw Error('wrong declaration accepted'); }
            catch (e) { assert(e instanceof realm.TypeError, 'wrong declaration error'); }
          }
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn dataset_and_token_reflectors_keep_their_intrinsic_templates() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const el = other.document.createElement('span');
          const list = el.classList, map = el.dataset;
          const {add, contains} = realm.DOMTokenList.prototype;
          check(realm, list, add);
          assert(list instanceof other.DOMTokenList && map instanceof other.DOMStringMap, 'wrapper realm');
          map.myKey = 'first';
          map[42] = 'answer';
          add.call(list, 'first');
          assert(map.myKey === 'first' && el.getAttribute('data-42') === 'answer', 'dataset indices');
          assert(contains.call(list, 'first') && list[0] === 'first', 'initial class');
          Object.setPrototypeOf(map, other.DOMTokenList.prototype);
          Object.setPrototypeOf(list, null);
          try { add.call(map, 'bad'); throw Error('dataset accepted as a class list'); }
          catch (e) { assert(e instanceof realm.TypeError, 'wrong list receiver error'); }
          map.myKey = 'second';
          add.call(list, 'second');
          assert(el.getAttribute('data-my-key') === 'second' && el.className === 'first second', 'shared owner');
          delete map[42];
          assert(!el.hasAttribute('data-42') && Object.keys(map).includes('myKey'), 'dataset enumeration');
          assert(el.dataset === map && el.classList === list, 'wrapper identity');
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn owner_and_selection_fields_follow_the_original_realm() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const el = other.document.createElement('span');
          const attrs = el.attributes;
          const selection = other.getSelection();
          const map = realm.NamedNodeMap.prototype;
          const proto = realm.Selection.prototype;
          const count = Object.getOwnPropertyDescriptor(proto, 'rangeCount').get;
          const length = Object.getOwnPropertyDescriptor(map, 'length').get;
          check(realm, attrs, length);
          check(realm, selection, count);
          check(realm, attrs, map.getNamedItem);
          check(realm, selection, proto.removeAllRanges);
          el.setAttribute('id', 'before');
          realm.document.adoptNode(el);
          el.setAttribute('id', 'after');
          assert(attrs === el.attributes && length.call(attrs) === 1, 'attribute owner');
          assert(map.getNamedItem.call(attrs, 'id').value === 'after', 'stale attribute');
          proto.removeAllRanges.call(selection);
          proto.selectAllChildren.call(selection, other.document.body);
          assert(count.call(selection) === 1, 'selection count');
          proto.removeAllRanges.call(selection);
          assert(count.call(selection) === 0 && length.call(attrs) === 1, 'selection clear');
          try { length.call(selection); throw Error('selection accepted as map'); }
          catch (e) { assert(e instanceof realm.TypeError, 'wrong map receiver error'); }
        }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn abstract_range_receivers_keep_live_and_static_state_separate() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const live = Reflect.construct(other.Range, [], other.DOMRect);
          const proto = realm.Range.prototype;
          const get = key => Object.getOwnPropertyDescriptor(realm.AbstractRange.prototype, key).get;
          const start = get('startContainer'), end = get('endOffset');
          check(realm, live, start);
          check(realm, live, proto.selectNodeContents);
          assert(start.call(live) === other.document, 'initial range');
          const text = other.document.createTextNode('abc');
          proto.selectNodeContents.call(live, text);
          const snapshot = new other.StaticRange({
            get startContainer() { assert(end.call(live) === 3, 'reentrant endpoint'); return text; },
            startOffset: 0, endContainer: text, endOffset: 3,
          });
          check(realm, snapshot, end);
          Object.setPrototypeOf(snapshot, proto);
          Object.setPrototypeOf(live, null);
          try { proto.selectNodeContents.call(snapshot, text); throw Error('static range accepted'); }
          catch (e) { assert(e instanceof realm.TypeError, 'wrong range receiver error'); }
          text.deleteData(1, 2);
          assert(end.call(live) === 1 && end.call(snapshot) === 3, 'range records overlap');
          assert(start.call(snapshot) === text && start.call(live) === text, 'range endpoints');
          assert(realm.Range.START_TO_END === 1 && proto.END_TO_START === 3, 'range constants');
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn converted_file_and_codec_inputs_publish_only_the_finished_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const file = Reflect.construct(other.File, [['abc'], 'sample'], other.Headers);
          const blob = new other.Blob([file]);
          const channel = new other.MessageChannel();
          const transfer = new other.DataTransfer();
          const headers = new other.Headers({x: 'test'});
          const get = (name, prop) => Object.getOwnPropertyDescriptor(realm[name].prototype, prop).get;
          const size = get('Blob', 'size');
          const name = get('File', 'name');
          for (const [target, member] of [
            [file, name], [file, size], [blob, size], [headers, realm.Headers.prototype.get],
            [new other.FileReader(), get('FileReader', 'readyState')],
            [transfer, get('DataTransfer', 'items')],
            [new other.TextEncoder(), realm.TextEncoder.prototype.encode],
            [new other.TextDecoder(), realm.TextDecoder.prototype.decode],
            [new other.DOMParser(), realm.DOMParser.prototype.parseFromString],
            [new other.XMLSerializer(), realm.XMLSerializer.prototype.serializeToString],
            [new other.XPathEvaluator(), realm.XPathEvaluator.prototype.evaluate],
            [channel, get('MessageChannel', 'port1')], [channel.port2, realm.MessagePort.prototype.close]
          ]) check(realm, target, member);
          Object.setPrototypeOf(file, null);
          Object.setPrototypeOf(blob, realm.File.prototype);
          assert(size.call(file) === 3 && name.call(file) === 'sample', 'file state');
          assert(size.call(blob) === 3, 'blob state');
          try { name.call(blob); throw Error('accepted Blob as File'); }
          catch (e) { assert(e instanceof realm.TypeError, 'invalid File receiver'); }
          transfer.items.add(file);
          assert(transfer.files[0] === file, 'file identity in DataTransfer');
          assert(get('MessageChannel', 'port1').call(channel) === channel.port1, 'port owner');
          realm.MessagePort.prototype.close.call(channel.port1);
          realm.MessagePort.prototype.close.call(channel.port2);
          const sentinel = {};
          let error;
          try {
            new other.File([], {toString() {
              assert(size.call(new other.Blob(['x'])) === 1, 'nested conversion');
              throw sentinel;
            }});
          } catch (e) { error = e; }
          assert(error === sentinel, 'conversion error');
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn xhr_state_and_upload_keep_separate_identities_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const xhr = Reflect.construct(other.XMLHttpRequest, [], other.DOMRect);
          const proto = realm.XMLHttpRequest.prototype;
          const state = Object.getOwnPropertyDescriptor(proto, 'readyState').get;
          const upload = Object.getOwnPropertyDescriptor(proto, 'upload').get;
          const progress = Object.getOwnPropertyDescriptor(realm.XMLHttpRequestEventTarget.prototype, 'onprogress');
          const target = upload.call(xhr);
          assert(target instanceof other.XMLHttpRequestUpload, 'wrong upload realm');
          check(realm, xhr, state);
          check(realm, xhr, upload);
          check(realm, target, progress.set);
          Object.setPrototypeOf(xhr, null);
          Object.setPrototypeOf(target, proto);
          const listener = () => {};
          progress.set.call(target, listener);
          assert(progress.get.call(xhr) === null && progress.get.call(target) === listener, 'shared event state');
          try { state.call(target); throw Error('upload accepted as XHR'); }
          catch (e) { assert(e instanceof realm.TypeError, 'wrong XHR receiver error'); }
          assert(state.call(xhr) === 0, 'initial readyState');
          proto.open.call(xhr, 'GET', 'https://example.org/demo');
          assert(state.call(xhr) === 1 && upload.call(xhr) === target, 'overlapping XHR fields');
          proto.abort.call(xhr);
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn collection_payloads_do_not_confuse_live_and_snapshot_ids() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, check, assert} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const root = other.document.createElement('div');
          root.innerHTML = '<i></i>'.repeat(1002);
          const first = root.firstChild, last = root.lastChild;
          const live = root.childNodes, elements = root.children;
          const snapshot = root.querySelectorAll('i');
          const small = root.querySelectorAll(':first-child');
          const parsed = new other.DOMParser().parseFromString('<i></i><i></i>', 'text/html').querySelectorAll('i');
          const list = realm.NodeList.prototype;
          const length = Object.getOwnPropertyDescriptor(list, 'length').get;
          const count = Object.getOwnPropertyDescriptor(realm.HTMLCollection.prototype, 'length').get;
          check(realm, live, length);
          check(realm, snapshot, list.item);
          check(realm, elements, count);
          Object.setPrototypeOf(live, null);
          Object.setPrototypeOf(elements, list);
          root.removeChild(first);
          root.removeChild(last);
          assert(length.call(live) === 1000 && count.call(elements) === 1000, 'live length');
          assert(length.call(snapshot) === 1002 && length.call(small) === 1, 'snapshot length');
          assert(list.item.call(snapshot, 1001) === last && snapshot[0] === first, 'slice identity');
          assert(list.item.call(small, 0) === first && length.call(parsed) === 2, 'small and parsed snapshots');
          assert(list.item.call(live, 0) === root.firstChild, 'live identity');
          try { length.call(elements); throw Error('collection sibling accepted'); }
          catch (e) { assert(e instanceof realm.TypeError, 'collection type'); }
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn traversal_methods_use_the_receivers_page_and_state_id() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
        const {child, assert, check} = receiverChecks;
        for (const realm of [window, child]) {
          const owner = realm === window ? child : window;
          const root = owner.document.createElement('main');
          const leaf = owner.document.createElement('div');
          root.appendChild(leaf);
          const iterator = owner.document.createNodeIterator(root, 1);
          const walker = owner.document.createTreeWalker(root, 1);
          const iterate = realm.NodeIterator.prototype.nextNode;
          const walk = realm.TreeWalker.prototype.nextNode;
          const node = Object.getOwnPropertyDescriptor(realm.TreeWalker.prototype, 'currentNode');
          check(realm, iterator, iterate);
          check(realm, walker, walk);
          check(realm, walker, node.get);
          check(realm, walker, node.set);
          Object.setPrototypeOf(iterator, realm.TreeWalker.prototype);
          Object.setPrototypeOf(walker, null);
          for (const [fn, receiver] of [[iterate, walker], [walk, iterator]]) {
            try { fn.call(receiver); throw Error('sibling traversal accepted'); }
            catch (e) { assert(e instanceof realm.TypeError, 'wrong traversal error'); }
          }
          assert(iterate.call(iterator) === root, 'iterator root');
          assert(walk.call(walker) === leaf && node.get.call(walker) === leaf, 'walker child');
          node.set.call(walker, root);
          assert(iterate.call(iterator) === leaf && node.get.call(walker) === root, 'independent state');
          assert(iterate.call(iterator) === null && walk.call(walker) === leaf, 'end of traversal');
        }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn rectangle_coordinates_never_select_the_native_type() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {child, assert, check} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === child ? window : child;
          const x = Object.getOwnPropertyDescriptor(realm.DOMRectReadOnly.prototype, 'x').get;
          const set = Object.getOwnPropertyDescriptor(realm.DOMRect.prototype, 'x').set;
          const rect = new other.DOMRect(0, 8, -5, 6);
          const readonly = new other.DOMRectReadOnly(1, 2, 3, 4);
          check(realm, rect, x);
          check(realm, rect, set);
          Object.setPrototypeOf(rect, null);
          Object.setPrototypeOf(readonly, realm.DOMRect.prototype);
          let reads = 0;
          try {
            set.call(readonly, {valueOf(){ ++reads; return 3; }});
            throw Error('read-only receiver accepted');
          } catch (error) { assert(error instanceof realm.TypeError, 'wrong setter brand'); }
          assert(reads === 0 && x.call(readonly) === 1, 'premature conversion');
          for (const n of [0, 1, 317, -0, -1, 4294967295, NaN, Infinity]) {
            set.call(rect, {valueOf() { return n; }});
            assert(Object.is(x.call(rect), n), 'lost coordinate');
            const [a, b] = realm.structuredClone([rect, readonly]);
            assert(a instanceof realm.DOMRect && Object.is(a.x, n), 'mutable clone');
            assert(a.width === -5 && a.height === 6 && a.y === 8, 'overlapping fields');
            assert(!(b instanceof realm.DOMRect) && x.call(b) === 1, 'immutable clone');
          }
        }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn geometry_receivers_preserve_native_shape_after_conversion_and_cloning() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
        const {child, assert, check} = receiverChecks;
        for (const realm of [window, child]) {
          const other = realm === window ? child : window;
          const attr = (name, key) => Object.getOwnPropertyDescriptor(realm[name].prototype, key);
          const x = attr('DOMPointReadOnly', 'x').get;
          const setX = attr('DOMPoint', 'x').set;
          const e = attr('DOMMatrixReadOnly', 'e').get;
          const p1 = attr('DOMQuad', 'p1').get;
          const bounds = realm.DOMQuad.prototype.getBounds;
          const point = Reflect.construct(other.DOMPoint, [3], other.DOMPointReadOnly);
          const matrix = new other.DOMMatrix([1, 0, 0, 1, 9, 4]);
          const quad = new other.DOMQuad({x: 3}, {x: 8});
          check(realm, point, x);
          check(realm, point, setX);
          check(realm, matrix, e);
          check(realm, quad, p1);
          check(realm, quad, bounds);
          let converted = false;
          const readOnly = Reflect.construct(other.DOMPointReadOnly, [1], other.DOMPoint);
          try {
            setX.call(readOnly, {valueOf() { converted = true; return 0; }});
            throw Error('wrote to read-only point');
          } catch (error) { assert(error instanceof realm.TypeError, 'setter brand'); }
          assert(!converted, 'converted argument on rejected receiver');
          for (const item of [point, readOnly, matrix, quad]) Object.setPrototypeOf(item, null);
          setX.call(point, {valueOf() { return x.call(new other.DOMPoint(6)); }});
          assert(x.call(point) === 6 && x.call(readOnly) === 1, 'point mutability');
          assert(e.call(matrix) === 9, 'matrix translation');
          assert(x.call(p1.call(quad)) === 3 && bounds.call(quad).width === 8, 'quad coordinates');
          const clone = realm.structuredClone([point, readOnly, matrix, quad]);
          assert(clone[0] instanceof realm.DOMPoint && x.call(clone[0]) === 6, 'point clone');
          assert(!(clone[1] instanceof realm.DOMPoint) && x.call(clone[1]) === 1, 'readonly clone');
          assert(e.call(clone[2]) === 9 && bounds.call(clone[3]).width === 8, 'matrix and quad clone');
          class Point extends other.DOMPoint {}
          assert(x.call(new Point(7)) === 7, 'native subclass');
          const marker = {};
          const fail = () => { throw marker; };
          for (const construct of [
            () => new Point({valueOf: fail}),
            () => new other.DOMMatrixReadOnly([1, 0, 0, 1, {valueOf: fail}, 0]),
            () => new other.DOMQuad({get x() { fail(); }})
          ]) {
            let error;
            try { construct(); } catch (cause) { error = cause; }
            assert(error === marker, 'preserve conversion failure');
          }
        }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn set_matrix_value_checks_mutable_receivers_before_string_conversion() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const set = realm.DOMMatrix.prototype.setMatrixValue;
        const matrix = new other.DOMMatrix();
        check(realm, matrix, set);
        let error, conversions = 0;
        try {
          set.call(new other.DOMMatrixReadOnly(), {toString() { conversions++; return ''; }});
        } catch (e) { error = e; }
        assert(error instanceof realm.TypeError && conversions === 0, 'read-only receiver');

        const get = Object.getOwnPropertyDescriptor(other.DOMMatrix.prototype, 'e').get;
        Object.setPrototypeOf(matrix, null);
        const returned = set.call(matrix, 'matrix(1, 0, 0, 1, 4, 6)');
        assert(returned === matrix && get.call(matrix) === 4, 'detached mutable receiver');
        assert(set.call(matrix, '') === matrix && get.call(matrix) === 0, 'reset');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_file_and_exception_receivers_keep_inherited_brands_after_cloning() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const input = other.document.createElement('input');
        input.type = 'file';
        const file = new other.File(['hi'], 'file.txt');
        const unicode = new other.File(['hi'], '資料😃.txt', {lastModified: 1729});
        const clone = other.structuredClone(unicode);
        clone.__lmFileName = 'public';
        clone.__lmFileRelativePath = 'public/path';
        for (const [property, expected] of [['name', '資料😃.txt'], ['webkitRelativePath', ''], ['lastModified', 1729]]) {
          const read = Object.getOwnPropertyDescriptor(realm.File.prototype, property).get;
          check(realm, clone, read);
          Object.setPrototypeOf(clone, null);
          assert(read.call(clone) === expected, 'File.' + property);
        }
        const date = Object.getOwnPropertyDescriptor(realm.File.prototype, 'lastModifiedDate').get.call(clone);
        assert(date instanceof other.Date && date.getTime() === 1729, 'file date realm');
        const stream = realm.Blob.prototype.stream;
        check(realm, clone, stream);
        assert(stream.call(clone) instanceof other.ReadableStream, 'File stream realm');
        const slice = realm.Blob.prototype.slice;
        check(realm, clone, slice);
        const part = slice.call(clone, 1, 2, 'TEXT/PLAIN');
        assert(part instanceof other.Blob && part.type === 'text/plain' && part.size === 1, 'borrowed File slice');
        const quota = new other.QuotaExceededError('limit', {quota: 3, requested: 5});
        for (const [name, property, value] of [
            ['Blob', 'size', file],
            ['Blob', 'type', new other.File(['a'], 'data', {type: 'TEXT/PLAIN'})],
            ['File', 'name', other.structuredClone(file)],
            ['FileList', 'length', input.files],
            ['FileReader', 'readyState', new other.FileReader()],
            ['DOMException', 'name', quota],
            ['QuotaExceededError', 'requested', other.structuredClone(quota)],
            ['WebTransportError', 'source', new other.WebTransportError()],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        check(realm, file, realm.Blob.prototype.text, true);
        assert(realm.Blob.prototype.slice.call(file, 1).size === 1, 'foreign file slice');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_fetch_and_url_members_accept_only_their_native_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const xhr = new other.XMLHttpRequest();
        const onload = Object.getOwnPropertyDescriptor(realm.XMLHttpRequestEventTarget.prototype, 'onload');
        for (const target of [xhr, xhr.upload]) {
          check(realm, target, onload.get);
          check(realm, target, onload.set);
          const proto = Object.getPrototypeOf(target);
          Object.setPrototypeOf(target, null);
          const fn = () => {};
          onload.set.call(target, fn);
          assert(onload.get.call(target) === fn, 'borrowed XHR handler');
          onload.set.call(target, null);
          assert(onload.get.call(target) === null, 'cleared XHR handler');
          Object.setPrototypeOf(target, proto);
        }
        const response = new other.Response('abc', {headers: {x: 'foreign'}});
        const url = new other.URL('https://example.test:8080/?a=one&b=two');
        for (const [name, property, value] of [
            ['Request', 'method', new other.Request(url.href)],
            ['Response', 'status', response],
            ['URL', 'port', url],
            ['URLSearchParams', 'size', url.searchParams],
            ['URLPattern', 'pathname', new other.URLPattern({pathname: '/a'})],
            ['TextEncoder', 'encoding', new other.TextEncoder()],
            ['TextDecoder', 'encoding', new other.TextDecoder()],
            ['XMLHttpRequest', 'readyState', xhr],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        const headers = Object.getOwnPropertyDescriptor(realm.Response.prototype, 'headers').get.call(response);
        const data = new other.FormData();
        data.append('x', 'body');
        for (const [type, instance, expected] of [
            [realm.Headers, headers, 'foreign'], [realm.FormData, data, 'body'],
        ]) {
          check(realm, instance, type.prototype.get);
          Object.setPrototypeOf(instance, null);
          assert(type.prototype.get.call(instance, 'x') === expected, type.name);
        }
        check(realm, response, realm.Response.prototype.text, true);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_abort_members_keep_the_controller_signal_after_prototype_removal() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const controller = new other.AbortController();
        const signal = controller.signal;
        const get = (C, key) => Object.getOwnPropertyDescriptor(C.prototype, key).get;
        const read = get(realm.AbortController, 'signal');
        const abort = realm.AbortController.prototype.abort;
        const status = get(realm.AbortSignal, 'aborted');
        const reason = get(realm.AbortSignal, 'reason');
        for (const fn of [read, abort]) check(realm, controller, fn);
        for (const fn of [reason, status, realm.AbortSignal.prototype.throwIfAborted]) check(realm, signal, fn);
        Object.setPrototypeOf(controller, null);
        Object.setPrototypeOf(signal, null);
        assert(read.call(controller) === signal && !status.call(signal), 'signal identity');
        const token = {};
        abort.call(controller, token);
        assert(status.call(signal) && reason.call(signal) === token, 'native abort state');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_screen_and_device_motion_components_accept_foreign_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        getters(realm, 'Screen', other.screen, ['width', 'height', 'orientation']);
        getters(realm, 'ScreenOrientation', other.screen.orientation, ['type', 'angle']);
        const motion = new other.DeviceMotionEvent('devicemotion', {
          acceleration: {x: 1, y: 2, z: 3}, rotationRate: {alpha: 4, beta: 5, gamma: 6},
        });
        getters(realm, 'DeviceMotionEventAcceleration', motion.acceleration, ['x', 'y']);
        getters(realm, 'DeviceMotionEventRotationRate', motion.rotationRate, ['alpha', 'beta']);
        const read = Object.getOwnPropertyDescriptor(realm.DeviceMotionEventAcceleration.prototype, 'z').get;
        const vector = motion.acceleration;
        Object.setPrototypeOf(vector, null);
        assert(read.call(vector) === 3, 'acceleration');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_task_and_messaging_objects_accept_foreign_native_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const channel = new other.MessageChannel();
        const broadcast = new other.BroadcastChannel('window-signature');
        const controller = new other.TaskController();
        const abortSignal = Object.getOwnPropertyDescriptor(realm.AbortController.prototype, 'signal').get;
        check(realm, controller, abortSignal);
        assert(abortSignal.call(controller) === controller.signal, 'task signal');
        const aborted = Object.getOwnPropertyDescriptor(realm.AbortSignal.prototype, 'aborted').get;
        const onabort = Object.getOwnPropertyDescriptor(realm.AbortSignal.prototype, 'onabort');
        for (const fn of [aborted, onabort.get, onabort.set]) check(realm, controller.signal, fn);
        const signal = controller.signal;
        const notification = new other.Notification('test');
        for (const [name, property, value] of [
            ['BroadcastChannel', 'name', broadcast],
            ['MessagePort', 'onmessage', channel.port1],
            ['TaskSignal', 'priority', signal],
            ['Notification', 'title', notification],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        const change = realm.TaskController.prototype.setPriority;
        const handler = () => {};
        onabort.set.call(signal, handler);
        assert(!aborted.call(signal) && onabort.get.call(signal) === handler, 'borrowed abort state');
        check(realm, controller, change);
        Object.setPrototypeOf(controller, null);
        change.call(controller, 'background');
        const priority = Object.getOwnPropertyDescriptor(realm.TaskSignal.prototype, 'priority').get;
        assert(priority.call(signal) === 'background', 'changed priority');
        realm.MessagePort.prototype.close.call(channel.port1);
        channel.port2.close();
        realm.BroadcastChannel.prototype.close.call(broadcast);
        realm.Notification.prototype.close.call(notification);
        receiverChecks.getters(realm, 'Navigator', other.navigator, ['language', 'vendor', 'maxTouchPoints']);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn webrtc_declarations_validate_foreign_receivers_before_converting_arguments() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const pc = new other.RTCPeerConnection();
        const channel = pc.createDataChannel('foreign');
        getters(realm, 'RTCPeerConnection', pc, ['signalingState', 'iceGatheringState', 'iceConnectionState',
          'connectionState', 'localDescription', 'currentLocalDescription', 'pendingLocalDescription']);
        for (const name of ['getConfiguration', 'setConfiguration', 'createDataChannel', 'close']) {
          check(realm, pc, realm.RTCPeerConnection.prototype[name]);
        }
        for (const name of ['createOffer', 'setLocalDescription']) {
          check(realm, pc, realm.RTCPeerConnection.prototype[name], true);
        }
        assert(realm.RTCPeerConnection.prototype.createDataChannel.call(pc, 'borrowed').label === 'borrowed', 'foreign peer method');
        getters(realm, 'RTCDataChannel', channel, ['label', 'ordered', 'maxPacketLifeTime', 'maxRetransmits',
          'protocol', 'negotiated', 'id', 'readyState', 'bufferedAmount', 'binaryType']);
        for (const name of ['send', 'close']) check(realm, channel, realm.RTCDataChannel.prototype[name]);
        const candidate = new other.RTCIceCandidate({candidate: 'candidate:1 1 UDP 1 127.0.0.1 9 typ host', sdpMid: '0'});
        getters(realm, 'RTCIceCandidate', candidate, ['candidate', 'sdpMid', 'sdpMLineIndex', 'foundation',
          'component', 'priority', 'address', 'protocol', 'port', 'type', 'tcpType', 'relatedAddress',
          'relatedPort', 'usernameFragment', 'relayProtocol', 'url']);
        check(realm, candidate, realm.RTCIceCandidate.prototype.toJSON);
        assert(realm.RTCIceCandidate.prototype.toJSON.call(candidate).candidate === candidate.candidate, 'foreign ICE method');
        const description = new other.RTCSessionDescription({type: 'offer', sdp: 'foreign'});
        getters(realm, 'RTCSessionDescription', description, ['type', 'sdp']);
        check(realm, description, realm.RTCSessionDescription.prototype.toJSON);
        assert(realm.RTCSessionDescription.prototype.toJSON.call(description).sdp === 'foreign', 'foreign description method');
        realm.RTCPeerConnection.prototype.close.call(pc);
      }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_mixins_check_the_owning_node_interface_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const doc = other.document;
        for (const [owner, parent] of [
          ['Document', doc.implementation.createHTMLDocument('title')],
          ['DocumentFragment', doc.createDocumentFragment()],
          ['DocumentFragment', doc.createElement('div').attachShadow({mode:'open'})],
          ['Element', doc.createElement('form')],
          ['Element', doc.createElement('div')],
        ]) {
          const api = realm[owner].prototype;
          const child = doc.createElement('span');
          const text = doc.createTextNode('test');
          for (const fn of [api.append, api.querySelector, api.querySelectorAll]) check(realm, parent, fn);
          if (owner !== 'Document') api.append.call(parent, text, child);
          const first = parent.firstElementChild;
          getters(realm, owner, parent, ['children', 'childElementCount', 'firstElementChild', 'lastElementChild']);
          if (owner !== 'Document') {
            getters(realm, 'CharacterData', text, ['nextElementSibling']);
            getters(realm, 'Element', child, ['previousElementSibling']);
            const before = realm.Element.prototype.before;
            check(realm, child, before);
            before.call(child, doc.createElement('b'));
            assert(text.nextElementSibling.localName === 'b', 'inserted sibling');
            realm.CharacterData.prototype.remove.call(text);
            assert(!text.parentNode, 'removed text');
          } else {
            realm.DocumentType.prototype.remove.call(parent.doctype);
            assert(!parent.doctype, 'removed doctype');
          }
          Object.setPrototypeOf(parent, null);
          assert(api.querySelector.call(parent, first.localName) === first, owner + ' query');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_element_reflection_survives_adoption_and_public_prototype_changes() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const doc = new other.DOMParser().parseFromString('<form><select id="sel"></select></form>', 'text/html');
        const id = Object.getOwnPropertyDescriptor(realm.Element.prototype, 'id');
        const {getAttribute, setAttribute, hasAttribute, querySelector} = realm.Element.prototype;
        for (const el of [
            other.document.createElement('input'), doc.querySelector('select'),
            doc.querySelector('form').cloneNode(true), doc.createElementNS('http://www.w3.org/2000/svg', 'g'),
            doc.createElementNS('http://www.w3.org/1998/Math/MathML', 'mi'),
            doc.createElementNS('urn:elements', 'root')]) {
          for (const member of [id.get, id.set, getAttribute, setAttribute, hasAttribute, querySelector])
            check(realm, el, member);
          id.set.call(el, 'first');
          assert(getAttribute.call(el, 'id') === 'first', 'reflection');
          realm.document.adoptNode(el);
          Object.setPrototypeOf(el, null);
          setAttribute.call(el, 'id', 'second');
          assert(id.get.call(el) === 'second' && hasAttribute.call(el, 'id'), 'adopted element');
          assert(querySelector.call(el, '.none') === null, 'query');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[tokio::test]
async fn navigator_declarations_preserve_receiver_checks_and_promise_identity_across_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://declarative-receivers.test/",
        &loader,
    );
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("declarative_receivers.js")).unwrap();
    vm.eval(r#"(async () => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const nav = other.navigator;
        for (const name of ['getGamepads', 'javaEnabled', 'sendBeacon', 'vibrate', 'getAutoplayPolicy']) {
          check(realm, nav, realm.Navigator.prototype[name]);
        }
        check(realm, nav, realm.Navigator.prototype.getBattery, true);
        getters(realm, 'Navigator', nav, ['cookieEnabled', 'credentials', 'language', 'userAgent', 'connection']);
        assert(realm.Navigator.prototype.javaEnabled.call(nav) === false, 'foreign Navigator method');
        const localConnection = realm.navigator.connection;
        const saveData = Object.getOwnPropertyDescriptor(localConnection, 'saveData').get;
        check(realm, nav.connection, saveData);
        assert(saveData.call(nav.connection) === nav.connection.saveData, 'foreign connection getter');
        for (const name of ['addEventListener', 'removeEventListener']) check(realm, nav.connection, localConnection[name]);
        const battery = await nav.getBattery();
        const localBattery = await realm.navigator.getBattery();
        const charging = Object.getOwnPropertyDescriptor(battery, 'charging');
        assert(charging.writable && charging.enumerable && charging.configurable, 'battery status descriptor');
        battery.charging = false;
        assert(!battery.charging && localBattery.charging, 'separate battery properties');
        for (const [owner, target, keys] of [
            [localConnection, nav.connection, ['onchange']],
            [localBattery, battery, ['onchargingchange', 'onchargingtimechange', 'ondischargingtimechange', 'onlevelchange']],
            [realm.navigator.serviceWorker, nav.serviceWorker, ['onmessage', 'onmessageerror', 'oncontrollerchange']],
        ]) {
          for (const key of keys) {
            const {get, set} = Object.getOwnPropertyDescriptor(owner, key);
            check(realm, target, get);
            check(realm, target, set);
            const fn = () => {};
            set.call(target, fn);
            assert(get.call(target) === fn && get.call(owner) === null, 'borrowed ' + key);
            set.call(target, null);
          }
        }
        const start = realm.navigator.serviceWorker.startMessages;
        check(realm, nav.serviceWorker, start);
        assert(start.call(nav.serviceWorker) === undefined, 'foreign startMessages');
        const controller = Object.getOwnPropertyDescriptor(realm.navigator.serviceWorker, 'controller').get;
        check(realm, nav.serviceWorker, controller);
        assert(controller.call(nav.serviceWorker) === nav.serviceWorker.controller, 'foreign controller');
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent']) check(realm, battery, localBattery[name]);
        check(realm, nav.permissions, realm.Permissions.prototype.query, true);
        check(realm, nav.userAgentData, realm.NavigatorUAData.prototype.toJSON);
        check(realm, nav.userAgentData, realm.NavigatorUAData.prototype.getHighEntropyValues, true);
        assert(realm.NavigatorUAData.prototype.toJSON.call(nav.userAgentData).platform === nav.userAgentData.platform, 'foreign UAData method');
        for (const name of ['getCurrentPosition', 'watchPosition', 'clearWatch']) check(realm, nav.geolocation, realm.Geolocation.prototype[name]);
        realm.Geolocation.prototype.clearWatch.call(nav.geolocation, 0);
        for (const name of ['decodingInfo', 'encodingInfo']) check(realm, nav.mediaCapabilities, realm.MediaCapabilities.prototype[name], true);
        for (const name of ['read', 'readText', 'write', 'writeText']) check(realm, nav.clipboard, realm.Clipboard.prototype[name], true);
        check(realm, nav.mediaDevices, realm.MediaDevices.prototype.getUserMedia, true);
        const item = new other.ClipboardItem({'text/plain': new other.Blob(['foreign'])});
        getters(realm, 'ClipboardItem', item, ['types', 'presentationStyle']);
        check(realm, item, realm.ClipboardItem.prototype.getType, true);
        const originalPromise = other.ClipboardItem.prototype.getType.call(item, 'text/plain');
        assert(realm.ClipboardItem.prototype.getType.call(item, 'text/plain') === originalPromise, 'getType preserves stored Promise identity');
        assert(realm.ClipboardItem.supports.call({}, 'text/plain'), 'static method has no receiver guard');
        const bucket = await nav.storageBuckets.open('receiver-bucket');
        getters(realm, 'StorageBucket', bucket, ['name', 'caches']);
        const factoryGetter = Object.getOwnPropertyDescriptor(realm.StorageBucket.prototype, 'indexedDB').get;
        check(realm, bucket, factoryGetter);
        assert(typeof factoryGetter.call(bucket).open === 'function', 'foreign bucket factory getter');
      }
      return 'ok';
    })().then(result => {globalThis.receiverSetup = result;}, error => {globalThis.receiverSetup = String(error);})"#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(typeof receiverSetup !== 'undefined')",
        "true",
        "receiver setup should settle through storage tasks",
    )
    .await;
    assert_eq!(vm.eval("receiverSetup").unwrap(), "ok");
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_drawing_and_media_objects_keep_identity_outside_their_creation_realm() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const canvas = new other.OffscreenCanvas(4, 4);
        const context = canvas.getContext('2d');
        const bitmap = canvas.transferToImageBitmap();
        const frame = new other.VideoFrame(other.document.createElement('canvas'), {timestamp: 0});
        const chunk = new other.EncodedVideoChunk({type: 'key', data: new Uint8Array([1]), timestamp: 0});
        const styleMap = other.document.createElement('div').attributeStyleMap;
        for (const [name, property, value] of [
            ['ImageData', 'data', context.createImageData(2, 2)],
            ['ImageBitmap', 'width', bitmap],
            ['OffscreenCanvasRenderingContext2D', 'canvas', context],
            ['EncodedVideoChunk', 'byteLength', chunk],
            ['VideoColorSpace', 'primaries', new other.VideoColorSpace({primaries: 'bt709'})],
            ['VideoFrame', 'codedWidth', frame],
            ['FontFace', 'family', new other.FontFace('Example', 'local(Example)')],
            ['StylePropertyMapReadOnly', 'size', styleMap],
            ['StylePropertyMapReadOnly', 'size', other.document.body.computedStyleMap()],
        ]) {
          const read = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, read);
          Object.setPrototypeOf(value, null);
          assert(read.call(value) === expected, name + '.' + property);
        }
        realm.ImageBitmap.prototype.close.call(bitmap);
        realm.VideoFrame.prototype.close.call(frame);
        receiverChecks.getters(realm, 'FontFaceSet', other.document.fonts, ['status']);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn canvas_declarations_check_setters_before_conversion_and_keep_foreign_backing_state() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(async () => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const canvas = new other.OffscreenCanvas(2, 3);
        getters(realm, 'OffscreenCanvas', canvas, ['width', 'height']);
        for (const name of ['width', 'height']) {
          const setter = Object.getOwnPropertyDescriptor(realm.OffscreenCanvas.prototype, name).set;
          check(realm, canvas, setter);
          setter.call(canvas, 4);
          assert(canvas[name] === 4, 'foreign canvas setter updates receiver');
        }
        for (const name of ['getContext', 'transferToImageBitmap']) check(realm, canvas, realm.OffscreenCanvas.prototype[name]);
        check(realm, canvas, realm.OffscreenCanvas.prototype.convertToBlob, true);
        assert(realm.OffscreenCanvas.prototype.getContext.call(canvas, '2d') === canvas.getContext('2d'), 'foreign canvas context identity');
        const bitmap = await other.createImageBitmap(canvas);
        getters(realm, 'ImageBitmap', bitmap, ['width', 'height']);
        check(realm, bitmap, realm.ImageBitmap.prototype.close);
        realm.ImageBitmap.prototype.close.call(bitmap);
        assert(bitmap.width === 0 && bitmap.height === 0, 'foreign bitmap close updates receiver');
        const data = new other.ImageData(2, 3);
        getters(realm, 'ImageData', data, ['width', 'height', 'colorSpace', 'pixelFormat', 'data']);
        let error;
        const invalidSource = realm.createImageBitmap(new Proxy(canvas, {}));
        assert(Object.getPrototypeOf(invalidSource) === realm.Promise.prototype, 'image source rejection Promise realm');
        try {await invalidSource;} catch (caught) {error = caught;}
        assert(Object.getPrototypeOf(error) === realm.TypeError.prototype, 'image source parameter keeps native interface check');
      }
      return 'ok';
    })().then(result => {globalThis.receiverSetup = result;}, error => {globalThis.receiverSetup = String(error);})"#).unwrap();
    assert_eq!(vm.eval("receiverSetup").unwrap(), "ok");
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_ui_event_members_keep_inherited_brands_after_prototype_changes() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const pointer = new other.PointerEvent('pointerdown', {pointerId: 7, clientX: 12});
        const wheel = new other.WheelEvent('wheel', {deltaY: 5, clientX: 11});
        for (const event of [pointer, wheel, new other.MouseEvent('mousedown')]) {
          getters(realm, 'UIEvent', event, ['detail']);
          getters(realm, 'MouseEvent', event, ['clientX', 'button']);
        }
        getters(realm, 'WheelEvent', wheel, ['deltaY']);
        getters(realm, 'KeyboardEvent', new other.KeyboardEvent('keydown', {key: 'q'}), ['key']);
        getters(realm, 'InputEvent', new other.InputEvent('input', {data: 'A'}), ['data']);
        getters(realm, 'FocusEvent', new other.FocusEvent('focus'), ['relatedTarget']);
        getters(realm, 'CompositionEvent', new other.CompositionEvent('compositionend'), ['data']);
        const read = Object.getOwnPropertyDescriptor(realm.PointerEvent.prototype, 'pointerId').get;
        check(realm, pointer, read);
        Object.setPrototypeOf(pointer, null);
        assert(read.call(pointer) === 7, 'detached pointer event');
        const coalesced = realm.PointerEvent.prototype.getCoalescedEvents;
        check(realm, pointer, coalesced);
        const events = coalesced.call(pointer);
        assert(events instanceof other.Array && events.length === 0, 'coalesced events receiver realm');
        let error;
        try {read.call(wheel);} catch (caught) {error = caught;}
        assert(error instanceof realm.TypeError, 'wheel must not implement PointerEvent');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_platform_events_keep_their_declaring_interface_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        for (const [name, key, init] of [
          ['HashChangeEvent', 'newURL', {newURL: '#after'}],
          ['StorageEvent', 'key', {key: 'changed'}],
          ['TransitionEvent', 'propertyName', {propertyName: 'color'}],
          ['AnimationEvent', 'elapsedTime', {elapsedTime: 3}],
          ['PageTransitionEvent', 'persisted', {persisted: true}],
          ['SubmitEvent', 'submitter', {submitter: other.document.createElement('button')}],
          ['FormDataEvent', 'formData', {formData: new other.FormData()}],
          ['MediaQueryListEvent', 'matches', {matches: true}],
          ['ToggleEvent', 'newState', {newState: 'open'}],
          ['BlobEvent', 'data', {data: new other.Blob(['a'])}],
        ]) {
          const event = new other[name]('test', init);
          getters(realm, name, event, [key]);
          const read = Object.getOwnPropertyDescriptor(realm[name].prototype, key).get;
          Object.setPrototypeOf(event, null);
          assert(read.call(event) === init[key], name + ' payload');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_data_transfer_members_use_real_store_objects_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const transfer = new other.DataTransfer();
        const items = transfer.items;
        const entry = items.add('value', 'text/plain');
        const {getters} = receiverChecks;
        getters(realm, 'DataTransfer', transfer, ['dropEffect']);
        getters(realm, 'DataTransferItemList', items, ['length']);
        getters(realm, 'DataTransferItem', entry, ['kind', 'type']);
        const file = items.add(new other.File(['test'], 'entry'));
        getters(realm, 'FileSystemEntry', file.webkitGetAsEntry(), ['name', 'fullPath', 'isFile']);
        const read = realm.DataTransfer.prototype.getData;
        check(realm, transfer, read);
        check(realm, items, realm.DataTransferItemList.prototype.add);
        check(realm, entry, realm.DataTransferItem.prototype.getAsString);
        Object.setPrototypeOf(transfer, null);
        assert(read.call(transfer, 'text/plain') === 'value', 'data store');
        const item = new other.ClipboardItem({'text/plain': new other.Blob(['abc'], {type: 'text/plain'})});
        check(realm, item, realm.ClipboardItem.prototype.getType, true);
        const types = Object.getOwnPropertyDescriptor(realm.ClipboardItem.prototype, 'types').get;
        check(realm, item, types);
        assert(types.call(item)[0] === 'text/plain', 'clipboard type');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_event_getters_work_on_constructed_and_dispatched_wrappers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const target = new other.EventTarget();
        const legacy = other.document.createEvent('Event');
        legacy.initEvent('legacy', false, true);
        const stop = realm.Event.prototype.stopImmediatePropagation;
        check(realm, legacy, stop);
        for (const [name, property, event] of [
            ['Event', 'type', legacy],
            ['Event', 'type', new other.MouseEvent('inherited')],
            ['CloseEvent', 'code', new other.CloseEvent('closed', {code: 1000})],
            ['ErrorEvent', 'message', new other.ErrorEvent('problem', {message: 'error'})],
            ['MessageEvent', 'data', new other.MessageEvent('message', {data: 'payload'})],
            ['ProgressEvent', 'loaded', new other.ProgressEvent('progress', {loaded: 7})],
        ]) {
          const kind = event.type;
          const read = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = event[property];
          check(realm, event, read);
          const called = [];
          target.addEventListener(kind, e => {
            called.push(read.call(e));
            if (called.length === 2) stop.call(e);
          });
          target.dispatchEvent(event);
          target.addEventListener(kind, () => called.push('extra'));
          Object.setPrototypeOf(event, null);
          target.dispatchEvent(event);
          assert(called.length === 2 && called.every(value => value === expected), name + '.' + property);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[tokio::test]
async fn window_worker_handlers_are_own_accessors_with_native_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      const create = realm => {
        const url = realm.URL.createObjectURL(new realm.Blob([''], {type: 'text/javascript'}));
        try { return new realm.Worker(url); }
        finally { realm.URL.revokeObjectURL(url); }
      };
      const a = create(window), b = create(child);
      try {
        for (const [realm, owner, receiver] of [[window, a, b], [child, b, a]]) {
          for (const key of ['onmessage', 'onmessageerror', 'onerror']) {
            const d = Object.getOwnPropertyDescriptor(owner, key);
            check(realm, receiver, d.get);
            check(realm, receiver, d.set);
            const handler = () => {};
            d.set.call(receiver, handler);
            assert(d.get.call(receiver) === handler && d.get.call(owner) === null, 'borrowed ' + key);
            d.set.call(receiver, null);
          }
        }
      } finally { a.terminate(); b.terminate(); }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_navigation_handlers_are_bound_to_their_declaring_interface_and_wrapper() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const nav = realm.navigation, entry = nav.currentEntry;
        const properties = ['onnavigate', 'onnavigatesuccess', 'onnavigateerror', 'oncurrententrychange'];
        for (const [source, receiver, wrong, keys] of [
          [nav, other.navigation, entry, properties],
          [entry, other.navigation.currentEntry, nav, ['ondispose']],
        ]) {
          for (const key of keys) {
            const {get, set, enumerable, configurable} = Object.getOwnPropertyDescriptor(source, key);
            assert(enumerable && configurable && get.length === 0 && set.length === 1, key + ' descriptor');
            assert(get.name === 'get ' + key && set.name === 'set ' + key, key + ' names');
            for (const fn of [get, set]) {
              check(realm, receiver, fn);
              let error;
              try { fn.call(wrong, null); } catch (e) { error = e; }
              assert(error instanceof realm.TypeError, key + ' wrong interface');
            }
            const log = [];
            const handler = function(e) { log.push(this === receiver && e.currentTarget === receiver); };
            set.call(receiver, handler);
            assert(get.call(receiver) === handler && get.call(source) === null, key + ' handler owner');
            receiver.dispatchEvent(new other.Event(key.slice(2)));
            set.call(receiver, null);
            receiver.dispatchEvent(new other.Event(key.slice(2)));
            assert(log.join() === 'true' && get.call(receiver) === null, key + ' dispatch and clear');
          }
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_navigation_entry_and_shared_worker_own_members_check_foreign_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      const create = realm => {
        const url = realm.URL.createObjectURL(new realm.Blob([''], {type: 'text/javascript'}));
        try { return new realm.SharedWorker(url); }
        finally { realm.URL.revokeObjectURL(url); }
      };
      const a = create(window), b = create(child);
      try {
        for (const [realm, owner, receiver] of [[window, a, b], [child, b, a]]) {
          const {get, set} = Object.getOwnPropertyDescriptor(owner, 'onerror');
          check(realm, receiver, get);
          check(realm, receiver, set);
          const fn = () => {};
          set.call(receiver, fn);
          assert(get.call(receiver) === fn && get.call(owner) === null, 'shared worker handler');
          set.call(receiver, null);
          const entry = realm.navigation.currentEntry;
          const foreign = (realm === window ? child : window).navigation.currentEntry;
          for (const key of ['url', 'index', 'id', 'key', 'sameDocument']) {
            const read = Object.getOwnPropertyDescriptor(entry, key).get;
            check(realm, foreign, read);
            assert(read.call(foreign) === foreign[key], 'navigation entry ' + key);
          }
          check(realm, foreign, entry.getState);
          assert(entry.getState.call(foreign) === foreign.getState(), 'navigation state');
        }
      } finally { a.port.close(); b.port.close(); }
      let event;
      navigation.addEventListener('navigate', item => {event = item}, {once: true});
      navigation.navigate('#entry');
      for (const key of ['intercept', 'deferPageSwap', 'scroll']) check(window, event, event[key]);
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_borrowed_navigate_event_intercept_uses_the_dispatching_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {assert} = receiverChecks;
      let previous;
      const results = [];
      const intercept = (method, event) => {
        try {
          method.call(event);
          return 'ok';
        } catch (error) {
          return error.name;
        }
      };
      navigation.addEventListener('navigate', event => { previous = event; }, {once: true});
      navigation.navigate('#first');
      navigation.addEventListener('navigate', current => {
        results.push(intercept(current.intercept, previous));
        results.push(intercept(previous.intercept, current));
      }, {once: true});
      navigation.navigate('#second');
      assert(results.join(',') === 'InvalidStateError,ok', 'borrowed intercept ' + results);

      const target = 'https://navigation-target.example/next';
      const checkBlocked = navigate => {
        const seen = [];
        navigation.addEventListener('navigate', event => {
          seen.push(event.canIntercept);
          seen.push(intercept(event.intercept, event));
          seen.push(intercept(previous.intercept, event));
          seen.push(intercept(event.intercept, previous));
          event.preventDefault();
          seen.push(intercept(previous.intercept, event));
        }, {once: true});
        navigate();
        assert(seen.join(',') === 'false,SecurityError,SecurityError,InvalidStateError,InvalidStateError',
               'blocked intercept ' + seen);
      };
      const credentials = new URL('/next', location.href);
      credentials.username = 'guest';
      checkBlocked(() => { location.href = credentials.href; });
      const blob = URL.createObjectURL(new Blob(['next']));
      try {
        checkBlocked(() => { location.href = blob; });
      } finally { URL.revokeObjectURL(blob); }
      checkBlocked(() => { location.href = target; });
      checkBlocked(() => {
        const result = navigation.navigate(target);
        result.committed.catch(() => {});
        result.finished.catch(() => {});
      });
    })()"#,
    )
    .unwrap();
}

#[test]
fn window_page_timing_navigation_and_browser_bars_accept_foreign_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const perf = other.performance;
        getters(realm, 'Performance', perf, ['timing', 'navigation', 'eventCounts']);
        const memory = Object.getOwnPropertyDescriptor(realm.Performance.prototype, 'memory').get;
        check(realm, perf, memory);
        assert(typeof memory.call(perf).jsHeapSizeLimit === 'number', 'borrowed performance memory');
        getters(realm, 'PerformanceTiming', perf.timing, ['navigationStart', 'domComplete']);
        getters(realm, 'PerformanceNavigation', perf.navigation, ['type', 'redirectCount']);
        getters(realm, 'BarProp', other.menubar, ['visible']);
        getters(realm, 'Navigation', other.navigation, ['canGoBack', 'canGoForward']);
        const entry = perf.getEntriesByType('navigation')[0];
        getters(realm, 'PerformanceNavigationTiming', entry, ['domComplete', 'type']);
        getters(realm, 'PerformanceResourceTiming', entry, ['nextHopProtocol', 'transferSize', 'fetchStart']);
        const read = Object.getOwnPropertyDescriptor(realm.PerformanceNavigationTiming.prototype, 'type').get;
        const expected = entry.type;
        Object.setPrototypeOf(entry, null);
        assert(read.call(entry) === expected, 'navigation type');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

pub(super) fn check_window_members(body: &str) {
    let mut vm = receiver_test_vm();
    vm.eval(&format!(
        r#"(() => {{
          const {{child, assert, check}} = receiverChecks;
          for (const realm of [window, child]) {{
            const other = realm === window ? child : window;
            {body}
          }}
        }})()"#
    ))
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_dom_observers_and_records_check_real_receivers_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const node = other.document.createElement('div');
        const observer = new other.MutationObserver(() => {});
        const observe = realm.MutationObserver.prototype.observe;
        const take = realm.MutationObserver.prototype.takeRecords;
        check(realm, observer, observe);
        check(realm, observer, take);
        observe.call(observer, node, {attributes: true});
        node.setAttribute('title', 'changed');
        Object.setPrototypeOf(observer, null);
        const [record] = take.call(observer);
        getters(realm, 'MutationRecord', record, ['target', 'type', 'attributeName']);
        assert(record.target === node && record.attributeName === 'title', 'observed attribute');
        realm.MutationObserver.prototype.disconnect.call(observer);
        const intersection = new other.IntersectionObserver(() => {});
        getters(realm, 'IntersectionObserver', intersection, ['root', 'rootMargin']);
        for (const [type, object] of [
          ['IntersectionObserver', intersection], ['ResizeObserver', new other.ResizeObserver(() => {})],
        ]) {
          const disconnect = realm[type].prototype.disconnect;
          check(realm, object, realm[type].prototype.observe);
          check(realm, object, disconnect);
          Object.setPrototypeOf(object, null);
          disconnect.call(object);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_performance_entries_and_observers_use_their_creation_templates() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const clock = other.performance;
        const mark = clock.mark('example', {detail: 17});
        const measure = clock.measure('span', {start: 'example', detail: 12});
        for (const [name, property, value] of [
            ['Performance', 'timeOrigin', clock],
            ['PerformanceEntry', 'name', mark],
            ['PerformanceEntry', 'entryType', measure],
            ['PerformanceMark', 'detail', mark],
            ['PerformanceMeasure', 'detail', measure],
        ]) {
          const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, getter);
          const proto = Object.getPrototypeOf(value);
          try {
            Object.setPrototypeOf(value, null);
            assert(getter.call(value) === expected, name + '.' + property);
          } finally {
            Object.setPrototypeOf(value, proto);
          }
        }
        const entryJSON = realm.PerformanceEntry.prototype.toJSON;
        check(realm, mark, entryJSON);
        Object.setPrototypeOf(mark, null);
        assert(entryJSON.call(mark).name === 'example', 'entry snapshot');
        for (const name of ['PerformanceObserver', 'ReportingObserver']) {
          const observer = new other[name](() => {});
          const disconnect = realm[name].prototype.disconnect;
          check(realm, observer, disconnect);
          Object.setPrototypeOf(observer, null);
          assert(disconnect.call(observer) === undefined, name);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn shared_value_and_event_declarations_keep_native_brands_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(r#"(() => {
      const {child, assert, check, getters} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const channel = new other.BroadcastChannel('receiver-check');
        getters(realm, 'BroadcastChannel', channel, ['name', 'onmessage', 'onmessageerror']);
        for (const name of ['postMessage', 'close']) check(realm, channel, realm.BroadcastChannel.prototype[name]);
        const localChannel = new realm.BroadcastChannel('receiver-check');
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent']) check(realm, channel, localChannel[name]);
        for (const name of ['onmessage', 'onmessageerror']) {
          const setter = Object.getOwnPropertyDescriptor(realm.BroadcastChannel.prototype, name).set;
          check(realm, channel, setter);
          const handler = () => {};
          setter.call(channel, handler);
          assert(channel[name] === handler, 'foreign channel handler identity');
        }
        let events = 0;
        const listener = () => events++;
        localChannel.addEventListener.call(channel, 'probe', listener);
        localChannel.dispatchEvent.call(channel, new other.Event('probe'));
        localChannel.removeEventListener.call(channel, 'probe', listener);
        assert(events === 1, 'foreign channel listener state');
        channel.close(); localChannel.close();
        const notification = new other.Notification('foreign');
        getters(realm, 'Notification', notification, ['title', 'data', 'tag', 'dir', 'lang', 'body', 'icon',
          'image', 'badge', 'vibrate', 'timestamp', 'renotify', 'silent', 'requireInteraction', 'actions']);
        getters(realm, 'Notification', notification, ['onclick', 'onerror', 'onshow', 'onclose']);
        for (const name of ['onclick', 'onerror', 'onshow', 'onclose']) {
          const setter = Object.getOwnPropertyDescriptor(realm.Notification.prototype, name).set;
          check(realm, notification, setter);
          const handler = () => {};
          setter.call(notification, handler);
          assert(notification[name] === handler, 'foreign notification handler identity');
        }
        const localNotification = new realm.Notification('local');
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent', 'close']) check(realm, notification, localNotification[name]);
        const encoder = new other.TextEncoder();
        const decoder = new other.TextDecoder();
        getters(realm, 'TextEncoder', encoder, ['encoding']);
        getters(realm, 'TextDecoder', decoder, ['encoding', 'fatal', 'ignoreBOM']);
        for (const name of ['encode', 'encodeInto']) check(realm, encoder, realm.TextEncoder.prototype[name]);
        check(realm, decoder, realm.TextDecoder.prototype.decode);
        const encoded = realm.TextEncoder.prototype.encode.call(encoder, 'foreign');
        assert(realm.TextDecoder.prototype.decode.call(decoder, encoded) === 'foreign', 'foreign codec backing state');
        const point = new other.DOMPoint(1, 2, 3, 4);
        getters(realm, 'DOMPoint', point, ['x', 'y', 'z', 'w']);
        for (const name of ['x', 'y', 'z', 'w']) check(realm, point, Object.getOwnPropertyDescriptor(realm.DOMPoint.prototype, name).set);
        check(realm, point, realm.DOMPoint.prototype.toJSON);
        const setter = Object.getOwnPropertyDescriptor(realm.DOMPoint.prototype, 'x').set;
        Object.setPrototypeOf(point, null);
        setter.call(point, 9);
        assert(realm.DOMPoint.prototype.toJSON.call(point).x === 9, 'native brand survives prototype mutation');
        class Encoder extends other.TextEncoder {}
        assert(realm.TextEncoder.prototype.encode.call(new Encoder(), 'subclass').length === 8, 'native subclass receiver');
        const keyword = new other.CSSKeywordValue('auto');
        check(realm, keyword, realm.CSSStyleValue.prototype.toString);
        assert(realm.CSSStyleValue.prototype.toString.call(keyword) === 'auto', 'foreign Typed OM value');
      }
    })()"#).unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_model_context_members_check_owners_and_promise_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const context = other.document.modelContext;
        const proto = realm.ModelContext.prototype;
        check(realm, context, proto.registerTool, true);
        check(realm, context, proto.getTools, true);
        check(realm, context, proto.executeTool, true);
        const descriptor = Object.getOwnPropertyDescriptor(proto, 'ontoolactivated');
        check(realm, context, descriptor.get);
        check(realm, context, descriptor.set);
        const listener = () => {};
        descriptor.set.call(context, listener);
        assert(descriptor.get.call(context) === listener, 'foreign tool handler');
        descriptor.set.call(context, null);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_geometry_and_text_getters_accept_real_objects_after_prototype_removal() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const canvas = other.document.createElement('canvas');
        const context = canvas.getContext('2d');
        for (const [name, property, value] of [
            ['TextMetrics', 'width', context.measureText('width')],
            ['CSSUnitValue', 'value', other.CSS.px(4)],
            ['CSSKeywordValue', 'value', new other.CSSKeywordValue('auto')],
            ['CSSColor', 'colorSpace', new other.CSSColor('srgb', [1, 0, 0])],
            ['DOMRect', 'x', new other.DOMRect(4, 3, 2, 1)],
            ['DOMRectReadOnly', 'right', other.structuredClone(new other.DOMRect(2, 3, 4, 5))],
            ['DOMQuad', 'p1', new other.DOMQuad()],
            ['DOMMatrix', 'm11', new other.DOMMatrix()],
            ['DOMMatrixReadOnly', 'is2D', new other.DOMMatrix()],
        ]) {
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, get);
          Object.setPrototypeOf(value, null);
          assert(get.call(value) === expected, name + '.' + property);
        }
        const px = other.CSS.px(12);
        const equals = realm.CSSNumericValue.prototype.equals;
        check(realm, px, equals);
        Object.setPrototypeOf(px, null);
        assert(equals.call(px, realm.CSS.px(12)), 'foreign numeric value');
        assert(realm.CSSStyleValue.prototype.toString.call(px) === '12px', 'foreign style value');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_media_and_canvas_members_check_the_concrete_receiver() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        for (const doc of [other.document, other.document.implementation.createHTMLDocument('')]) {
          const audio = doc.createElement('audio');
          const video = doc.createElement('video');
          const canvas = doc.createElement('canvas');
          for (const el of [audio, video]) {
            getters(realm, 'HTMLMediaElement', el, ['paused', 'volume']);
            getters(realm, 'HTMLMediaElement', el, ['textTracks', 'preservesPitch']);
            getters(realm, 'HTMLElement', el, ['virtualKeyboardPolicy']);
            check(realm, el, realm.HTMLMediaElement.prototype.play, true);
          }
          getters(realm, 'HTMLVideoElement', video, ['width', 'videoWidth']);
          getters(realm, 'HTMLCanvasElement', canvas, ['width', 'height']);
          getters(realm, 'HTMLBodyElement', doc.body, ['bgColor']);
          const read = Object.getOwnPropertyDescriptor(realm.HTMLVideoElement.prototype, 'width').get;
          const paused = Object.getOwnPropertyDescriptor(realm.HTMLMediaElement.prototype, 'paused').get;
          Object.setPrototypeOf(video, null);
          assert(read.call(video) === 0 && paused.call(video), 'bare video');
          let error;
          try { read.call(audio); } catch (e) { error = e; }
          assert(error instanceof realm.TypeError, 'video member accepted audio');
          const getContext = realm.HTMLCanvasElement.prototype.getContext;
          check(realm, canvas, getContext);
          Object.setPrototypeOf(canvas, null);
          assert(getContext.call(canvas, 'unknown') === null, 'bare canvas');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_style_mixins_accept_native_elements_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const doc = other.document;
        const svg = tag => doc.createElementNS('http://www.w3.org/2000/svg', tag);
        for (const [owner, target] of [
          ['HTMLElement', doc.createElement('span')], ['HTMLElement', doc.createElement('select')],
          ['SVGElement', svg('path')],
          ['MathMLElement', doc.createElementNS('http://www.w3.org/1998/Math/MathML', 'math')],
        ]) {
          getters(realm, owner, target, ['attributeStyleMap']);
          const getter = Object.getOwnPropertyDescriptor(realm[owner].prototype, 'attributeStyleMap').get;
          const map = target.attributeStyleMap;
          Object.setPrototypeOf(target, null);
          assert(getter.call(target) === map, owner + ' style map');
        }
        getters(realm, 'HTMLLinkElement', doc.createElement('link'), ['sheet']);
        getters(realm, 'HTMLStyleElement', doc.createElement('style'), ['sheet']);
        getters(realm, 'SVGStyleElement', svg('style'), ['sheet']);
        getters(realm, 'ProcessingInstruction', doc.createProcessingInstruction('test', ''), ['sheet']);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_html_and_svg_base_members_accept_all_document_factories() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const inert = other.document.implementation.createHTMLDocument('');
        const parsed = new other.DOMParser().parseFromString(
            '<form><select name="field"><option>one</option></select></form>', 'text/html');
        const title = Object.getOwnPropertyDescriptor(realm.HTMLElement.prototype, 'title');
        const form = parsed.querySelector('form');
        const select = form.field;
        const shape = inert.createElementNS('http://www.w3.org/2000/svg', 'rect');
        for (const [name, key, node] of [
            ['HTMLFormElement', 'length', form],
            ['HTMLSelectElement', 'length', select],
            ['HTMLButtonElement', 'type', other.document.createElement('button')],
            ['HTMLImageElement', 'alt', inert.createElement('img')],
            ['HTMLDivElement', 'align', inert.createElement('div').cloneNode()],
            ['SVGElement', 'className', shape],
        ]) {
          const read = Object.getOwnPropertyDescriptor(realm[name].prototype, key).get;
          check(realm, node, read);
          const expected = node[key];
          if (node !== shape) {
            check(realm, node, title.set);
            title.set.call(node, 'foreign');
            assert(title.get.call(node) === 'foreign', name + ' inherited title');
          }
          realm.document.adoptNode(node);
          Object.setPrototypeOf(node, null);
          assert(read.call(node) === expected, name + ' after adoption');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_node_signatures_accept_detached_controls_and_check_before_conversion() {
    let mut vm = new_storage_html_test_vm("https://node-signature.test/");
    let result = vm
        .eval(
            r#"(() => {
        const other = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const parsed = new other.DOMParser().parseFromString('<body><input>', 'text/html');
        const inert = other.document.implementation.createHTMLDocument('');
        const value = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
        const control = parsed.querySelector('input');
        for (const input of [control, inert.createElement('input'), inert.importNode(control),
                            control.cloneNode(), document.createElement('input')]) {
            value.set.call(input, 'ok');
            if (value.get.call(input) !== 'ok') return 'read';
            document.adoptNode(input);
            Object.setPrototypeOf(input, null);
            if (value.get.call(input) !== 'ok') return 'adopted';
        }
        let effects = 0;
        const proxy = new Proxy(control, {get(){ effects++; }});
        for (const target of [proxy, Object.create(control), inert.createElement('textarea')]) {
            let error;
            try { value.set.call(target, {toString(){ effects++; return 'changed'; }}); }
            catch (e) { error = e; }
            if (!(error instanceof TypeError) || effects) return 'receiver';
        }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn window_audio_graph_receivers_keep_their_context_and_parameter_identity() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const context = new other.OfflineAudioContext(1, 256, 48000);
        const gain = context.createGain();
        const oscillator = context.createOscillator();
        const source = context.createBufferSource();
        const buffer = context.createBuffer(1, 128, 48000);
        getters(realm, 'BaseAudioContext', context, ['sampleRate', 'destination']);
        getters(realm, 'BaseAudioContext', context, ['state', 'currentTime', 'audioWorklet']);
        getters(realm, 'OfflineAudioContext', context, ['length']);
        getters(realm, 'AudioBuffer', buffer, ['sampleRate', 'length']);
        getters(realm, 'GainNode', gain, ['gain']);
        getters(realm, 'AudioParam', gain.gain, ['value']);
        getters(realm, 'OscillatorNode', oscillator, ['type']);
        getters(realm, 'AudioBufferSourceNode', source, ['loop']);
        getters(realm, 'AudioDestinationNode', context.destination, ['maxChannelCount']);
        const channels = Object.getOwnPropertyDescriptor(realm.AudioNode.prototype, 'channelCount');
        const max = Object.getOwnPropertyDescriptor(realm.AudioDestinationNode.prototype, 'maxChannelCount').get;
        check(realm, gain, channels.get);
        check(realm, gain, channels.set);
        assert(channels.get.call(gain) === 2, 'initial gain channels');
        channels.set.call(gain, 3);
        assert(channels.get.call(gain) === 3, 'mutable gain channels');
        const wide = new other.OfflineAudioContext({numberOfChannels: 4, length: 256, sampleRate: 48000});
        const base = realm.BaseAudioContext.prototype;
        const listen = Object.getOwnPropertyDescriptor(base, 'listener').get;
        check(realm, wide, listen);
        assert(listen.call(wide) === wide.listener && wide.listener instanceof other.AudioListener, 'audio listener realm');
        for (const [method, args = []] of [
            ['createGain'], ['createOscillator'], ['createAnalyser'], ['createDelay'],
            ['createWaveShaper'], ['createChannelMerger'], ['createChannelSplitter'],
            ['createConstantSource'], ['createBufferSource'], ['createBiquadFilter'],
            ['createIIRFilter', [[1, 0], [1]]], ['createConvolver'], ['createStereoPanner'],
            ['createPanner'], ['createDynamicsCompressor'],
        ]) {
          check(realm, wide, base[method]);
          const made = Reflect.apply(base[method], wide, args);
          assert(made instanceof other.AudioNode && made.context === wide, method + ' receiver realm');
        }
        check(realm, wide, base.createPeriodicWave);
        const wave = base.createPeriodicWave.call(wide, [0, 0], [0, 1]);
        assert(wave instanceof other.PeriodicWave, 'periodic wave realm');
        for (const [dest, count] of [[context.destination, 1], [wide.destination, 4]]) {
          assert(channels.get.call(dest) === count && max.call(dest) === count, 'offline channel count');
          channels.set.call(dest, count);
          let error;
          try { channels.set.call(dest, 2); } catch (caught) { error = caught; }
          assert(error?.name === 'NotSupportedError' && channels.get.call(dest) === count, 'fixed offline channels');
        }
        const realtime = new other.AudioContext().destination;
        assert(channels.get.call(realtime) === 2, 'initial realtime channels');
        channels.set.call(realtime, 1);
        assert(channels.get.call(realtime) === 1 && max.call(realtime) === 2, 'realtime channel limit');
        const get = Object.getOwnPropertyDescriptor(realm.AudioNode.prototype, 'context').get;
        for (const node of [gain, source, oscillator, context.destination]) {
          check(realm, node, get);
          check(realm, node, realm.AudioNode.prototype.connect);
          getters(realm, 'AudioNode', node, ['numberOfInputs', 'numberOfOutputs', 'channelCountMode', 'channelInterpretation']);
          Object.setPrototypeOf(node, null);
          assert(get.call(node) === context, 'audio node context');
          const count = node === context.destination ? 1 : node === gain ? 3 : 2;
          assert(channels.get.call(node) === count, 'channel count after prototype replacement');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_token_lists_and_media_ranges_use_the_checked_element() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        for (const [name, tag, key] of [
          ['HTMLAnchorElement', 'a', 'relList'],
          ['HTMLLinkElement', 'link', 'sizes'],
          ['HTMLOutputElement', 'output', 'htmlFor'],
          ['HTMLIFrameElement', 'iframe', 'sandbox'],
        ]) {
          const element = other.document.createElement(tag);
          const expected = element[key];
          const get = Object.getOwnPropertyDescriptor(realm[name].prototype, key).get;
          check(realm, element, get);
          Object.setPrototypeOf(element, null);
          assert(get.call(element) === expected && expected instanceof other.DOMTokenList, key);
        }
        for (const key of ['buffered', 'played', 'seekable']) {
          const video = other.document.createElement('video');
          const get = Object.getOwnPropertyDescriptor(realm.HTMLMediaElement.prototype, key).get;
          check(realm, video, get);
          Object.setPrototypeOf(video, null);
          const ranges = get.call(video);
          assert(ranges instanceof other.TimeRanges && ranges.length === 0, key);
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_media_stream_members_validate_native_streams_and_canvas_tracks() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const stream = other.document.createElement('canvas').captureStream(0);
        const [track] = stream.getVideoTracks();
        const read = realm.MediaStream.prototype.getTracks;
        const {addTrack, removeTrack, getTrackById} = realm.MediaStream.prototype;
        const active = Object.getOwnPropertyDescriptor(realm.MediaStream.prototype, 'active').get;
        const id = track.id;
        const copy = new realm.MediaStream([track, track]);
        assert(read.call(copy).length === 1 && active.call(copy), 'native track identity');
        for (const fn of [addTrack, removeTrack]) {
          let error;
          try { fn.call(copy, new Proxy(track, {})); } catch (e) { error = e; }
          assert(error instanceof realm.TypeError, 'track argument brand');
        }
        const kind = Object.getOwnPropertyDescriptor(realm.MediaStreamTrack.prototype, 'kind').get;
        const request = realm.CanvasCaptureMediaStreamTrack.prototype.requestFrame;
        const enabled = Object.getOwnPropertyDescriptor(realm.MediaStreamTrack.prototype, 'enabled');
        const ended = Object.getOwnPropertyDescriptor(realm.MediaStreamTrack.prototype, 'onended');
        for (const fn of [enabled.get, enabled.set, ended.get, ended.set]) check(realm, track, fn);
        check(realm, stream, read);
        check(realm, track, kind);
        check(realm, track, request);
        Object.setPrototypeOf(stream, null);
        Object.setPrototypeOf(track, null);
        const result = read.call(stream);
        assert(result.length === 1 && result[0] === track && kind.call(track) === 'video', 'media stream');
        addTrack.call(stream, track);
        assert(read.call(stream).length === 1 && getTrackById.call(stream, id) === track, 'same track');
        removeTrack.call(copy, track);
        assert(!active.call(copy) && active.call(stream), 'independent stream membership');
        enabled.set.call(track, false);
        const handler = () => {};
        ended.set.call(track, handler);
        assert(!enabled.get.call(track) && ended.get.call(track) === handler, 'borrowed track state');
        assert(Object.getPrototypeOf(result) === other.Array.prototype, 'stream realm');
        request.call(track);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_text_track_and_cue_receivers_retain_identity_without_prototypes() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const video = other.document.createElement('video');
        const track = video.addTextTrack('subtitles', 'captions', 'en');
        track.mode = 'hidden';
        const cue = new other.VTTCue(1, 2, 'text');
        cue.id = 'test';
        track.addCue(cue);
        getters(realm, 'TextTrackList', video.textTracks, ['length']);
        getters(realm, 'TextTrack', track, ['label', 'mode']);
        getters(realm, 'TextTrackCue', cue, ['startTime', 'track']);
        const pause = Object.getOwnPropertyDescriptor(realm.TextTrackCue.prototype, 'pauseOnExit').set;
        check(realm, cue, pause);
        pause.call(cue, true);
        assert(cue.pauseOnExit, 'borrowed cue setter');
        getters(realm, 'TextTrackCueList', track.cues, ['length']);
        getters(realm, 'VTTCue', cue, ['text']);
        getters(realm, 'TimeRanges', video.buffered, ['length']);
        getters(realm, 'VideoPlaybackQuality', video.getVideoPlaybackQuality(), ['totalVideoFrames']);
        const find = realm.TextTrackCueList.prototype.getCueById;
        const cues = track.cues;
        check(realm, cues, find);
        Object.setPrototypeOf(cues, null);
        assert(find.call(cues, 'test') === cue, 'native cue identity');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_rtc_and_speech_members_check_receivers_before_argument_conversion() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const candidate = new other.RTCIceCandidate({candidate: '', sdpMid: '0'});
        const description = new other.RTCSessionDescription({type: 'offer', sdp: ''});
        getters(realm, 'RTCIceCandidate', candidate, ['candidate', 'sdpMid']);
        getters(realm, 'RTCSessionDescription', description, ['type', 'sdp']);
        const peer = new other.RTCPeerConnection();
        try {
          const channel = peer.createDataChannel('messages');
          getters(realm, 'RTCPeerConnection', peer, ['signalingState']);
          getters(realm, 'RTCDataChannel', channel, ['label']);
          check(realm, peer, realm.RTCPeerConnection.prototype.createOffer, true);
          check(realm, channel, realm.RTCDataChannel.prototype.send);
        } finally {
          peer.close();
        }
        const speech = new other.SpeechSynthesisUtterance('speak');
        const read = Object.getOwnPropertyDescriptor(realm.SpeechSynthesisUtterance.prototype, 'text').get;
        check(realm, speech, read);
        Object.setPrototypeOf(speech, null);
        assert(read.call(speech) === 'speak', 'speech text');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_streams_use_native_receivers_and_preserve_promise_getters() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        let rc, tc, wc, bytes;
        const readable = new other.ReadableStream({start(c) { rc = c; }});
        const writable = new other.WritableStream({start(c) { wc = c; }});
        const getWriter = realm.WritableStream.prototype.getWriter;
        check(realm, writable, getWriter);
        const locked = Object.getOwnPropertyDescriptor(realm.WritableStream.prototype, 'locked').get;
        assert(!locked.call(writable), 'fresh writable stream');
        const borrowed = getWriter.call(writable);
        assert(locked.call(writable), 'borrowed writer locks stream');
        borrowed.releaseLock();
        assert(!locked.call(writable), 'released writer unlocks stream');
        const transform = new other.TransformStream({start(c) { tc = c; }});
        const byob = new other.ReadableStream({type: 'bytes', start(c) { bytes = c; }});
        const reader = readable.getReader(), writer = writable.getWriter();
        const byteReader = byob.getReader({mode: 'byob'});
        const pending = byteReader.read(new other.Uint8Array(4));
        const request = bytes.byobRequest;
        const respond = realm.ReadableStreamBYOBRequest.prototype.respond;
        check(realm, request, respond);
        check(realm, byteReader, realm.ReadableStreamBYOBReader.prototype.read, true);
        for (const [name, property, value] of [
            ['ReadableStream', 'locked', readable],
            ['WritableStream', 'locked', writable],
            ['TransformStream', 'readable', transform],
            ['ReadableStreamDefaultController', 'desiredSize', rc],
            ['ReadableByteStreamController', 'desiredSize', bytes],
            ['ReadableStreamBYOBRequest', 'view', request],
            ['WritableStreamDefaultController', 'signal', wc],
            ['TransformStreamDefaultController', 'desiredSize', tc],
            ['ByteLengthQueuingStrategy', 'highWaterMark', new other.ByteLengthQueuingStrategy({highWaterMark: 3})],
            ['CountQueuingStrategy', 'highWaterMark', new other.CountQueuingStrategy({highWaterMark: 5})],
            ['CompressionStream', 'writable', new other.CompressionStream('gzip')],
            ['DecompressionStream', 'readable', new other.DecompressionStream('gzip')],
            ['ReadableStreamDefaultReader', 'closed', reader],
            ['ReadableStreamBYOBReader', 'closed', byteReader],
            ['WritableStreamDefaultWriter', 'closed', writer],
        ]) {
          const getter = Object.getOwnPropertyDescriptor(realm[name].prototype, property).get;
          const expected = value[property];
          check(realm, value, getter, property === 'closed');
          Object.setPrototypeOf(value, null);
          assert(getter.call(value) === expected, name + '.' + property);
        }
        respond.call(request, 1);
        assert(pending instanceof other.Promise, 'BYOB read realm');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_document_and_shadow_root_members_use_their_native_identity() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const html = other.document.implementation.createHTMLDocument('title');
        const xml = new other.DOMParser().parseFromString('<root/>', 'application/xml');
        const parser = new other.DOMParser();
        const root = Object.getOwnPropertyDescriptor(realm.Document.prototype, 'documentElement').get;
        for (const doc of [other.document, html, xml, parser.parseFromString('<b>ok</b>', 'text/html')]) {
          const expected = doc.documentElement;
          for (const member of [root, realm.Document.prototype.getElementById, realm.Document.prototype.createElement])
            check(realm, doc, member);
          if (doc !== other.document) Object.setPrototypeOf(doc, null);
          assert(root.call(doc) === expected, 'wrong document root');
          const node = realm.Document.prototype.createElement.call(doc, 'item');
          assert(node.ownerDocument === doc, 'wrong creation document');
        }
        const host = other.document.createElement('div');
        const shadow = host.attachShadow({mode: 'open'});
        const get = Object.getOwnPropertyDescriptor(realm.ShadowRoot.prototype, 'host').get;
        check(realm, shadow, get);
        Object.setPrototypeOf(shadow, null);
        assert(get.call(shadow) === host, 'wrong host');
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_animation_and_keyframe_effect_operations_check_native_receivers() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const {getters} = receiverChecks;
        const node = other.document.createElement('div');
        const effect = new other.KeyframeEffect(node, [{opacity: 0}, {opacity: 1}], 100);
        const animation = new other.Animation(effect);
        getters(realm, 'Document', other.document, ['timeline']);
        getters(realm, 'Animation', animation, ['playState', 'effect', 'id']);
        const style = other.document.createElement('style');
        style.textContent = '@keyframes opacityTest { from { opacity: 0 } to { opacity: 1 } } ' +
          '#anim { animation: opacityTest 100s infinite }';
        other.document.head.append(style);
        node.id = 'anim';
        other.document.body.append(node);
        const css = node.getAnimations()[0];
        getters(realm, 'Animation', css, ['id', 'effect', 'playbackRate']);
        check(realm, css, realm.Animation.prototype.pause);
        realm.Animation.prototype.pause.call(css);
        assert(css.playState === 'paused', 'borrowed pause on CSSAnimation');
        getters(realm, 'KeyframeEffect', effect, ['target']);
        const cancel = realm.Animation.prototype.cancel;
        const timing = realm.KeyframeEffect.prototype.getTiming;
        check(realm, animation, cancel);
        check(realm, effect, timing);
        check(realm, animation, Object.getOwnPropertyDescriptor(realm.Animation.prototype, 'finished').get, true);
        Object.setPrototypeOf(animation, null);
        Object.setPrototypeOf(effect, null);
        assert(timing.call(effect).duration === 100, 'keyframe duration');
        cancel.call(animation);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_range_and_xpath_members_keep_native_state_across_realms() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const doc = other.document;
        const node = doc.createTextNode('hello');
        const range = doc.createRange();
        range.selectNodeContents(node);
        const fixed = new other.StaticRange({startContainer: node, startOffset: 1, endContainer: node, endOffset: 3});
        for (const value of [range, fixed])
          receiverChecks.getters(realm, 'AbstractRange', value, ['startContainer', 'startOffset', 'endContainer', 'endOffset', 'collapsed']);
        const input = doc.createElement('input');
        input.value = 'hello';
        const opaque = input.createValueRange(1, 3);
        const start = Object.getOwnPropertyDescriptor(realm.AbstractRange.prototype, 'startContainer').get;
        const end = Object.getOwnPropertyDescriptor(realm.AbstractRange.prototype, 'endOffset').get;
        fixed.__moliOpaqueRangeId = fixed.__moliOpaqueRangeControl = 1;
        assert(start.call(fixed) === node && end.call(fixed) === 3, 'static boundaries');
        check(realm, opaque, end);
        Object.setPrototypeOf(opaque, null);
        assert(start.call(opaque) === null && end.call(opaque) === 3, 'opaque boundaries');
        realm.OpaqueRange.prototype.disconnect.call(opaque);
        assert(start.call(opaque) === null && end.call(opaque) === 0, 'disconnected boundaries');
        const set = realm.Range.prototype.setStart;
        const read = Object.getOwnPropertyDescriptor(realm.AbstractRange.prototype, 'startOffset').get;
        check(realm, range, set);
        let error;
        try { set.call(fixed, node, 0); } catch (e) { error = e; }
        assert(error instanceof realm.TypeError, 'validated mutable range');
        Object.setPrototypeOf(range, null);
        set.call(range, node, 2);
        assert(read.call(range) === 2, 'mutable Range');
        const result = doc.evaluate('count(//body)', doc, null, other.XPathResult.NUMBER_TYPE, null);
        receiverChecks.getters(realm, 'XPathResult', result, ['resultType', 'numberValue']);
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}

#[test]
fn window_supplementary_members_use_their_existing_owner_templates() {
    let mut vm = receiver_test_vm();
    vm.eval(
        r#"(() => {
      const {child, assert, check} = receiverChecks;
      for (const realm of [window, child]) {
        const other = realm === window ? child : window;
        const link = other.document.createElementNS('http://www.w3.org/2000/svg', 'a');
        const {getters} = receiverChecks;
        getters(realm, 'SVGAElement', link, ['target']);
        getters(realm, 'DOMPointReadOnly', new other.DOMPoint(1, 2), ['x', 'y', 'z', 'w']);
        getters(realm, 'XMLHttpRequest', new other.XMLHttpRequest(), ['responseXML']);
        const stringify = realm.DOMMatrixReadOnly.prototype.toString;
        for (const matrix of [new other.DOMMatrix(), new other.DOMMatrixReadOnly()]) {
          getters(realm, 'DOMMatrixReadOnly', matrix, ['a', 'm42', 'is2D', 'isIdentity']);
          const expected = String(matrix);
          check(realm, matrix, stringify);
          Object.setPrototypeOf(matrix, null);
          assert(stringify.call(matrix) === expected, 'borrowed DOMMatrix stringifier');
        }
      }
    })()"#,
    )
    .unwrap();
    finish_receiver_checks(&mut vm);
}
