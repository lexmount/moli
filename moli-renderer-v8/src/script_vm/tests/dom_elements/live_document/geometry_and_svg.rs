use super::*;

#[test]
fn svg_negative_radii_on_circles_and_rectangles_are_invalid_presentation_hints() {
    let mut vm = new_parsed_test_vm(
        "https://svg-negative-radii.test/",
        r#"<!doctype html><svg>
            <circle cx="-5" r="-3"/>
            <rect rx="-2px" ry="-10%"/>
        </svg>"#,
    );
    let values = vm
        .eval(
            r#"
        (() => {
            const [circle, rect] = document.querySelector('svg').children;
            const radius = getComputedStyle(circle);
            const corners = getComputedStyle(rect);
            const result = [radius.cx, radius.r, corners.rx, corners.ry];
            rect.setAttribute('rx', '0');
            rect.setAttribute('ry', '12');
            result.push(corners.rx, corners.ry);
            rect.ry.baseVal.valueAsString = '-4px';
            result.push(rect.getAttribute('ry'), corners.ry);
            rect.style.ry = '8px';
            result.push(corners.ry);
            rect.style.removeProperty('ry');
            result.push(corners.ry);
            rect.setAttribute('ry', '6');
            result.push(corners.ry);
            return result.join(',');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(values, "-5px,0px,auto,auto,0px,12px,-4px,auto,8px,auto,6px");
}

#[test]
fn svg_image_negative_dimensions_leave_the_css_size_auto() {
    let mut vm = new_parsed_test_vm(
        "https://svg-negative-size.test/",
        r#"<!doctype html><svg width="200" height="100">
            <image width="-10" height="20"/>
            <image width="10" height="-20"/>
            <image width="0" height="20"/>
        </svg>"#,
    );
    let sizes = vm
        .eval(
            r#"
        Array.from(document.querySelectorAll('image'), image => {
            const style = getComputedStyle(image);
            return [style.width, style.height].join(',');
        }).join('|')
    "#,
        )
        .unwrap();
    assert_eq!(sizes, "auto,20px|10px,auto|0px,20px");
}

#[test]
fn svg_embedded_elements_have_empty_bounds_until_both_dimensions_are_positive() {
    let mut vm = new_parsed_test_vm(
        "https://svg-empty-bounds.test/",
        r#"<!doctype html><svg width="200" height="100">
            <image x="7" y="13" width="0" height="40"/>
            <foreignObject x="7" y="13" width="30" height="-1"/>
        </svg>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const svg = document.querySelector('svg');
            const boxes = () => Array.from(svg.children, child => {
                const {x, y, width, height} = child.getBBox();
                return [x, y, width, height].join(',');
            }).join('|');
            const first = boxes();
            svg.getBoundingClientRect();
            const afterLayout = boxes();
            svg.firstElementChild.setAttribute('width', '30');
            svg.lastElementChild.setAttribute('height', '40');
            return [first, afterLayout, boxes()].join('/');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "0,0,0,0|0,0,0,0/0,0,0,0|0,0,0,0/7,13,30,40|7,13,30,40"
    );
}

#[test]
fn svg_matrix_operations_read_updated_components_through_registered_wrappers() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        globalThis.baseMatrix = svg.createSVGTransform().matrix;
        globalThis.offset = svg.createSVGTransform().matrix.translate(2, 3);
        baseMatrix.a = 4;
        baseMatrix.d = 5;
        globalThis.matrixView = new Proxy(baseMatrix, {});
        void (globalThis.offsetView = new Proxy(offset, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["matrixView", "offsetView"]);
    let result = vm.eval(r###"(() => {
        const product = matrixView.multiply(offsetView);
        if (product.e !== 8 || product.f !== 15) return 'order';
        if (matrixView.inverse().a !== 0.25 || matrixView.flipY().d !== -5) return 'inverse';
        baseMatrix.a = 2;
        if (matrixView.scaleNonUniform(3, 4).a !== 6 || matrixView.translate(4, 0).e !== 8) return 'updated';
        if (baseMatrix.e !== 0 || baseMatrix.d !== 5 || offset.e !== 2) return 'source';
        try { matrixView.rotateFromVector(0, 1); return 'vector'; }
        catch (e) { if (e.name !== 'InvalidAccessError') throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn wrapped_transform_lists_keep_a_single_native_item_array() {
    let mut vm = new_storage_html_test_vm(
        "https://wrapped-transform-lists-keep-a-single-native-item-array.test/",
    );
    vm.eval(
        r#"
globalThis.svgRoot = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
globalThis.transformOwner = document.createElementNS(svgRoot.namespaceURI, 'g');
transformOwner.setAttribute('transform', 'translate(1 2)');
globalThis.nativeItem = transformOwner.transform.baseVal;
"#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "nativeItem").into())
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
    let result = vm
        .eval(
            r#"
        (() => {
          if (wrapped.length !== 1 || wrapped.getItem(0) !== nativeItem.getItem(0)) return false;
          const next = svgRoot.createSVGTransform();
          next.setScale(2, 3);
          if (wrapped.appendItem(next) !== next || nativeItem.length !== 2 ||
              nativeItem.getItem(1) !== next) return false;
          const before = transformOwner.getAttribute('transform');
          next.setTranslate(7, 9);
          if (transformOwner.getAttribute('transform') === before) return false;
          if (wrapped.removeItem(1) !== next || nativeItem.length !== 1) return false;
          const after = transformOwner.getAttribute('transform');
          next.setTranslate(4, 5);
          if (transformOwner.getAttribute('transform') !== after) return false;
          wrapped.clear();
          return nativeItem.numberOfItems === 0;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_transform_insertion_copies_owned_items_but_adopts_detached_items() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-transform-insertion-copies-owned-items-but-adopts-detached-items.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const ns = "http://www.w3.org/2000/svg";
          const root = document.createElementNS(ns, "svg");
          const group = () => document.createElementNS(ns, "g");
          for (const insert of [(list, t) => list.appendItem(t), (list, t) => list.initialize(t),
                                (list, t) => list.insertItemBefore(t, 0), (list, t) => list.replaceItem(t, 0)]) {
            const a = group(), b = group();
            b.setAttribute("transform", "scale(2)");
            const left = a.transform.baseVal, right = b.transform.baseVal;
            const item = root.createSVGTransform();
            item.setRotate(47, 2, 3);
            if (left.appendItem(item) !== item) return false;
            const copy = insert(right, item);
            if (copy === item || copy.matrix === item.matrix || copy.angle !== item.angle ||
                copy.type !== item.type || copy.matrix.e !== item.matrix.e || left.getItem(0) !== item) return false;
            const before = b.getAttribute("transform");
            item.setTranslate(12, 14);
            if (b.getAttribute("transform") !== before || copy.angle !== 47) return false;
            copy.setScale(4, 5);
            if (item.matrix.e !== 12 || b.getAttribute("transform") === before) return false;
            const matrix = item.matrix;
            const removed = left.removeItem(0);
            if (right.appendItem(removed) !== removed) return false;
            const leftValue = a.getAttribute("transform");
            matrix.e = 31;
            const saved = b.cloneNode(false).transform.baseVal;
            if (removed.matrix !== matrix || a.getAttribute("transform") !== leftValue ||
                saved.getItem(saved.numberOfItems - 1).matrix.e !== 31 || copy.matrix.e !== 0) return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_shape_geometry_reads_css_used_lengths_without_writing_base_values() {
    let mut vm = new_parsed_test_vm(
        "https://svg-used-lengths.test/",
        r#"<!doctype html><svg width="200" height="100" viewBox="0 0 100 50">
        <rect id="shape" width="10" height="6" style="width: 20px"/>
        </svg>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const shape = document.getElementById('shape');
            const sample = () => [
                shape.getAttribute('width'),
                shape.width.baseVal.value,
                shape.getBBox().width,
                shape.isPointInFill({ x: 15, y: 3 }),
            ];
            const original = sample();
            shape.width.baseVal.valueAsString = '25%';
            const changedBase = sample();
            shape.style.removeProperty('width');
            const revealedAttribute = sample();
            shape.style.width = 'auto';
            return JSON.stringify([original, changedBase, revealedAttribute, sample()]);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[["10",10,20,true],["25%",25,20,true],["25%",25,25,true],["25%",25,0,false]]"#
    );
}

#[test]
fn svg_animated_string_attributes_preserve_lone_surrogates() {
    let mut vm = new_parsed_test_vm("https://svg-utf16.test/", "<body></body>");
    assert_eq!(
        vm.eval(r#"(() => {
            const value = 'before\uD800after';
            for (const [tag, property, attribute] of [['feTile', 'in1', 'in'], ['mpath', 'href', 'href']]) {
                const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
                const animated = element[property];
                animated.baseVal = value;
                if (animated.baseVal !== value || animated.animVal !== value || element.getAttribute(attribute) !== value) return false;
            }
            return true;
        })()"#).unwrap(),
        "true"
    );
}

#[test]
fn retained_svg_lengths_write_back_using_the_updated_list() {
    let mut vm = new_storage_html_test_vm("https://retained-svg-lengths.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const text = document.createElementNS('http://www.w3.org/2000/svg', 'text');
          for (const [write, unit, value] of [
            [item => item.value = 10, 5, 10],
            [item => item.valueAsString = '9px', 5, 9],
            [item => item.newValueSpecifiedUnits(5, 3), 5, 3],
            [item => item.convertToSpecifiedUnits(6), 6, 7]
          ]) {
            text.setAttribute('x', '1px 2px');
            const list = text.x.baseVal;
            const item = list.getItem(0);
            text.setAttribute('x', '7px 8px');
            write(item);
            const copy = text.cloneNode(false).x.baseVal;
            if (list[0] !== item || copy[0].unitType !== unit ||
                Math.abs(copy[0].value - value) > 1e-5 || copy[1].value !== 8) return false;
          }
          const [item, tail] = [text.x.baseVal[0], text.x.baseVal[1]];
          item.valueInSpecifiedUnits = { valueOf() { text.setAttribute('x', '12'); return 3; } };
          tail.value = 4;
          return text.getAttribute('x') === '3' && item.value === 3 && tail.value === 4;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn retained_svg_transform_lists_follow_attribute_replacements() {
    let mut vm = new_storage_html_test_vm("https://svg-transform-replacement.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          for (const [tag, attr] of [['g', 'transform'], ['clipPath', 'transform'], ['linearGradient', 'gradientTransform'],
                                      ['pattern', 'patternTransform']]) {
            const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
            const {baseVal: list, animVal: anim} = node[attr];
            for (const next of ['translate(1 2)', 'translate(4 5) scale(2 2)']) {
              node.setAttribute(attr, 'translate(1 2)');
              const old = list.getItem(0);
              node.setAttribute(attr, next);
              if (list.getItem(0) !== old || old.matrix.e !== (next.includes('scale') ? 4 : 1))
                return 'stale ' + attr;
              old.setScale(7, 8);
              if (anim.getItem(0).matrix.a !== 7 || anim.getItem(0).matrix.d !== 8)
                return 'write ' + attr;
              const count = next.includes('scale') ? 2 : 1;
              if (list.length !== count || anim.length !== count) return 'length ' + attr;
              const current = list.getItem(0);
              current.setTranslate(9, 10);
              if (anim.getItem(0).matrix.e !== 9) return 'animation ' + attr;
              current.matrix.e = {valueOf() { node.setAttribute(attr, 'scale(3 3)'); return 22; }};
              if (list.getItem(0) !== current || current.matrix.a !== 3 ||
                  current.matrix.e !== 22 || anim.getItem(0).matrix.e !== 22)
                return 'reentry ' + attr;
              node.removeAttribute(attr);
              current.setScale(1, 1);
              if (node.hasAttribute(attr) || list.length !== 0) return 'detached ' + attr;
            }
          }
          return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn retained_svg_numbers_follow_their_index_until_removal() {
    let mut vm = new_storage_html_test_vm("https://svg-number-list-replacement.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const text = document.createElementNS('http://www.w3.org/2000/svg', 'text');
          for (const [replacement, first, second] of [['40 50', 40, 50], ['10 20', 10, 20]]) {
            text.setAttribute('rotate', '10 20');
            const list = text.rotate.baseVal;
            const old = list.getItem(0);
            text.setAttribute('rotate', replacement);
            const current = list.getItem(0);
            if (current !== old || old.value !== first) return 'stale item ' + replacement;
            old.value = 60;
            if (old.value !== 60 || text.getAttribute('rotate') !== '60 ' + second)
              return 'stale write ' + replacement;
            current.value = 70;
            if (text.getAttribute('rotate') !== '70 ' + second) return 'live write';
          }
          const item = text.rotate.baseVal.getItem(0);
          item.value = { valueOf() { text.setAttribute('rotate', '12'); return 3; } };
          if (text.getAttribute('rotate') !== '3' || item.value !== 3) return 'reentry';
          text.removeAttribute('rotate');
          text.setAttribute('rotate', '12');
          item.value = 4;
          return text.getAttribute('rotate') === '12' && item.value === 4 ? 'ok' : 'detached';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn writable_svg_lists_clone_live_animated_items_and_reuse_detached_items() {
    let mut vm = new_storage_html_test_vm("https://svg-animated-list-copy.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const svg = name => document.createElementNS('http://www.w3.org/2000/svg', name);
          const text = svg('text');
          const polygon = svg('polygon');
          for (const [node, attr, base, anim, field, initial, changed] of [
            [text, 'x', text.x.baseVal, text.x.animVal, 'value', '10 20', '30 40'],
            [text, 'rotate', text.rotate.baseVal, text.rotate.animVal, 'value', '10 20', '30 40'],
            [polygon, 'points', polygon.points, polygon.animatedPoints, 'x', '1 2 3 4', '5 6 7 8'],
          ]) {
            for (const next of [initial, changed]) {
              node.setAttribute(attr, initial);
              const old = anim.getItem(0);
              node.setAttribute(attr, next);
              if (anim.getItem(0) !== old) return 'replaced ' + attr;
              const tail = field === 'x' ? '44 ' + next.split(' ')[1] : '44';
              const copy = base.appendItem(old);
              if (copy === old) return 'reused ' + attr;
              copy[field] = 44;
              if (node.getAttribute(attr) !== next + ' ' + tail) return 'write ' + attr;
              try { old[field] = 55; return 'writable ' + attr; }
              catch (e) { if (e.name !== 'NoModificationAllowedError') throw e; }
              node.removeAttribute(attr);
              old[field] = 55;
              if (anim.numberOfItems || base.numberOfItems) return 'still attached ' + attr;
              if (base.appendItem(old) !== old || base.getItem(0)[field] !== 55)
                return 'detached ' + attr;
            }
          }
          return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_point_lists_accept_dom_points_and_reject_non_point_receivers() {
    let mut vm = new_storage_html_test_vm("https://svg-point-list-brand.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const polygon = document.createElementNS('http://www.w3.org/2000/svg', 'polygon');
          polygon.setAttribute('points', '3 4');
          const points = polygon.points;
          for (const point of [new DOMPointReadOnly(1, 2), Object.create(DOMPoint.prototype)]) {
            try { points.appendItem(point); return 'accepted'; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
            if (points.length !== 1 || points[0].x !== 3 || points[0].y !== 4 || polygon.getAttribute('points') !== '3 4')
              return 'mutated';
          }
          const point = new DOMPoint(1, 2);
          if (points.appendItem(point) !== point || points[1] !== point) return 'identity';
          point.x = 5;
          return polygon.getAttribute('points') === '3 4 5 2' ? 'ok' : 'reflection';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_lengths_reflect_their_initial_value_for_out_of_range_writes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-length-range.test/",
        r#"<!doctype html><svg width="-4px"><rect x="-7" width="-5%" /></svg>"#,
    );
    let result = vm
        .eval(
            r#"
            (() => {
              const svg = document.querySelector("svg");
              const rect = svg.firstElementChild;
              if (svg.width.baseVal.valueAsString !== "100%" ||
                  rect.width.baseVal.valueAsString !== "0" || rect.x.baseVal.value !== -7)
                return "markup";

              for (const [tag, name, initial] of [
                ["svg", "height", "100%"], ["rect", "width", "0"],
                ["foreignObject", "width", "0"], ["pattern", "height", "0"],
                ["circle", "r", "0"], ["ellipse", "rx", "0"], ["rect", "ry", "0"],
                ["radialGradient", "r", "50%"], ["radialGradient", "fr", "0%"],
                ["marker", "markerWidth", "3"], ["text", "textLength", "0"],
              ]) {
                const element = document.createElementNS(svg.namespaceURI, tag);
                const {baseVal, animVal} = element[name];
                baseVal.newValueSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX, -2);
                if (element.getAttribute(name) !== "-2px") return tag + " serialization";
                for (const value of [baseVal, animVal]) {
                  const unit = initial.endsWith("%") ? SVGLength.SVG_LENGTHTYPE_PERCENTAGE
                                                     : SVGLength.SVG_LENGTHTYPE_NUMBER;
                  if (value.valueAsString !== initial || value.unitType !== unit ||
                      value.valueInSpecifiedUnits !== parseFloat(initial))
                    return tag + "." + name;
                }
                baseVal.valueAsString = "0px";
                if (animVal.valueAsString !== "0px") return tag + " zero";
                element.setAttribute(name, "8%");
                if (baseVal.valueAsString !== "8%" || animVal.valueAsString !== "8%")
                  return tag + " recovery";
              }
              const mask = document.createElementNS(svg.namespaceURI, "mask");
              for (const length of [svg.createSVGLength(), rect.x.baseVal, mask.width.baseVal]) {
                length.valueAsString = "-2px";
                if (length.valueAsString !== "-2px") return "signed length";
              }
              return "ok";
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_animated_lengths_reflect_initial_and_content_attribute_values() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-length-reflection.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const cases = [
                ["filter", SVGFilterElement, [
                  ["x", "-10%"], ["y", "-10%"],
                  ["width", "120%"], ["height", "120%"],
                ]],
                ["feBlend", SVGFEBlendElement, [
                  ["x", "0%"], ["y", "0%"],
                  ["width", "100%"], ["height", "100%"],
                ]],
                ["linearGradient", SVGLinearGradientElement, [
                  ["x1", "0%"], ["y1", "0%"], ["x2", "100%"], ["y2", "0%"],
                ]],
                ["marker", SVGMarkerElement, [
                  ["refX", "0"], ["refY", "0"],
                  ["markerWidth", "3"], ["markerHeight", "3"],
                ]],
                ["mask", SVGMaskElement, [
                  ["x", "-10%"], ["y", "-10%"],
                  ["width", "120%"], ["height", "120%"],
                ]],
                ["pattern", SVGPatternElement, [
                  ["x", "0"], ["y", "0"], ["width", "0"], ["height", "0"],
                ]],
                ["radialGradient", SVGRadialGradientElement, [
                  ["cx", "50%"], ["cy", "50%"], ["r", "50%"],
                  ["fx", "50%"], ["fy", "50%"], ["fr", "0%"],
                ]],
                ["svg", SVGSVGElement, [
                  ["x", "0"], ["y", "0"], ["width", "100%"], ["height", "100%"],
                ]],
                ["text", SVGTextContentElement, [["textLength", "0"]]],
                ["textPath", SVGTextPathElement, [["startOffset", "0"]]],
              ];

              for (const [tag, owner, attributes] of cases) {
                const element = document.createElementNS(ns, tag);
                for (const [name, initial] of attributes) {
                  const descriptor = Object.getOwnPropertyDescriptor(owner.prototype, name);
                  assert(typeof descriptor?.get === "function", `${owner.name}.${name} getter`);
                  assert(descriptor.set === undefined, `${owner.name}.${name} setter`);
                  assert(descriptor.enumerable && descriptor.configurable,
                    `${owner.name}.${name} flags`);

                  const animated = element[name];
                  assert(animated instanceof SVGAnimatedLength, `${tag}.${name} interface`);
                  assert(element[name] === animated, `${tag}.${name} SameObject`);
                  assert(animated.baseVal.valueAsString === initial,
                    `${tag}.${name} initial baseVal`);
                  assert(animated.animVal.valueAsString === initial,
                    `${tag}.${name} initial animVal`);

                  element.setAttribute(name, "42");
                  assert(element[name] === animated, `${tag}.${name} SameObject after set`);
                  assert(animated.baseVal.valueAsString === "42" &&
                    animated.animVal.valueAsString === "42", `${tag}.${name} content update`);

                  element.setAttribute(name, "foobar");
                  assert(element[name] === animated, `${tag}.${name} SameObject after invalid`);
                  assert(animated.baseVal.valueAsString === initial &&
                    animated.animVal.valueAsString === initial, `${tag}.${name} invalid fallback`);

                  element.removeAttribute(name);
                  assert(element[name] === animated, `${tag}.${name} SameObject after remove`);
                  assert(animated.baseVal.valueAsString === initial &&
                    animated.animVal.valueAsString === initial, `${tag}.${name} removed fallback`);
                }
              }
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated length reflection probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_animated_length_objects_follow_seeks_and_target_changes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-animated-length-timing.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.eval(
        r##"
        document.body.innerHTML = `
          <svg viewBox="0 0 200 100">
            <rect id="first" x="10" width="5" height="5"/>
            <rect id="second" x="20" width="5" height="5"/>
            <animate href="#first" xlink:href="#second" attributeName="x"
                     from="0" to="50%" dur="10s" repeatCount="2"
                     accumulate="sum" fill="freeze"/>
          </svg>`;
        "##,
    )
    .unwrap();
    let result = vm
        .eval(
            r#"
            (() => {
              const [first, second] = document.querySelectorAll('rect');
              const svg = first.ownerSVGElement;
              const animate = svg.querySelector('animate');
              const a = first.x.animVal;
              const b = second.x.animVal;
              svg.pauseAnimations();
              svg.setCurrentTime(2.5);
              if (a.value !== 25 || a.unitType !== SVGLength.SVG_LENGTHTYPE_NUMBER) return 'first half';
              svg.setCurrentTime(5);
              if (a.value !== 50 || a.valueInSpecifiedUnits !== 25 ||
                  a.valueAsString !== '25%' || a.unitType !== SVGLength.SVG_LENGTHTYPE_PERCENTAGE) return 'second half';
              if (first.getBBox().x !== 50 || second.getBBox().x !== 20) return 'sampled geometry';
              animate.removeAttribute('href');
              if (animate.targetElement !== second || a.value !== 10 || b.value !== 50) return 'retarget';
              if (first.getBBox().x !== 10 || second.getBBox().x !== 50) return 'retarget geometry';
              svg.setCurrentTime(20);
              if (b.value !== 200 || second.x.baseVal.value !== 20 ||
                  second.getAttribute('x') !== '20') return 'accumulated freeze';
              animate.remove();
              if (a !== first.x.animVal || b !== second.x.animVal || b.value !== 20) return 'restored base';
              return 'ok';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_animated_length_math_uses_the_current_viewport_and_font_size() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-animated-length-math.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    let result = vm
        .eval(
            r#"
            (() => {
              document.body.innerHTML = `
                <svg viewBox="0 0 200 100">
                  <rect x="calc(50px + 10%)" style="font-size: 20px">
                    <animate attributeName="x" to="calc(40% + 10px)" dur="10s"/>
                  </rect>
                </svg>`;
              const svg = document.querySelector('svg');
              const rect = svg.querySelector('rect');
              const animation = rect.querySelector('animate');
              const base = rect.x.baseVal;
              const animated = rect.x.animVal;
              const close = (a, b) => Math.abs(a - b) < 1e-4;
              svg.pauseAnimations();
              svg.setCurrentTime(5);
              if (!close(base.value, 70) || !close(animated.value, 80) ||
                  base.unitType !== SVGLength.SVG_LENGTHTYPE_UNKNOWN ||
                  base.valueInSpecifiedUnits !== 0 ||
                  animated.unitType !== SVGLength.SVG_LENGTHTYPE_NUMBER) return 'initial';
              svg.setAttribute('viewBox', '0 0 400 100');
              if (!close(base.value, 90) || !close(animated.value, 130)) return 'viewBox change';
              animation.setAttribute('to', 'calc(3 + 7)');
              if (!close(animated.value, 50)) return 'unitless calc';
              animation.remove();
              const set = document.createElementNS(svg.namespaceURI, 'set');
              set.setAttribute('attributeName', 'x');
              set.setAttribute('to', 'min(30%, calc(4em - 1px))');
              rect.append(set);
              if (!close(animated.value, 79)) return 'set';
              rect.style.fontSize = '30px';
              if (!close(animated.value, 119)) return 'font size change';
              set.remove();
              if (!close(animated.value, 90)) return 'animation removal';
              base.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX);
              if (!close(base.valueInSpecifiedUnits, 90) || base.unitType !== SVGLength.SVG_LENGTHTYPE_PX)
                return 'conversion';
              return 'ok';
            })()
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_filter_primitives_expose_native_dom_attributes() {
    let mut vm = new_parsed_test_vm("https://svg-filter-dom.test/", "<html><body></body></html>");
    assert_eq!(
        vm.eval(include_str!("svg_filter_primitives.js"))
            .expect("SVG filter DOM fixture should evaluate"),
        "true"
    );
}

#[test]
fn svg_enumeration_constants_have_webidl_descriptors() {
    let mut vm = new_storage_test_vm("https://svg-enumeration-constants.test/");
    let result = vm.eval(r#"
(() => {
  const assert = (condition, message) => { if (!condition) throw new Error(message); };
  const groups = [
    [SVGUnitTypes, [["SVG_UNIT_TYPE_UNKNOWN", 0], ["SVG_UNIT_TYPE_USERSPACEONUSE", 1], ["SVG_UNIT_TYPE_OBJECTBOUNDINGBOX", 2]]],
    [SVGGradientElement, [["SVG_SPREADMETHOD_UNKNOWN", 0], ["SVG_SPREADMETHOD_PAD", 1], ["SVG_SPREADMETHOD_REFLECT", 2], ["SVG_SPREADMETHOD_REPEAT", 3]]],
  ];
  for (const [constructor, constants] of groups) {
    for (const owner of [constructor, constructor.prototype]) {
      for (const [name, value] of constants) {
        const descriptor = Object.getOwnPropertyDescriptor(owner, name);
        assert(descriptor && descriptor.value === value, name + " value");
        assert(descriptor.enumerable && !descriptor.configurable && !descriptor.writable, name + " descriptor");
      }
    }
    let caught;
    try { new constructor(); } catch (error) { caught = error; }
    assert(caught instanceof TypeError, constructor.name + " illegal constructor");
  }
  const gradient = document.createElementNS("http://www.w3.org/2000/svg", "linearGradient");
  assert(gradient.SVG_SPREADMETHOD_REPEAT === 3, "gradient inherits constants");
  assert(SVGLinearGradientElement.SVG_SPREADMETHOD_REPEAT === 3, "constructor inherits constants");
  return "ok";
})()
"#).expect("SVG enumeration constants should use WebIDL descriptors");
    assert_eq!(result, "ok");
}

#[test]
fn svg_specialized_accessors_live_on_owner_prototypes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-specialized-prototype.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} missing on ${prototype.constructor?.name || "prototype"}`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(descriptor.set === undefined, `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
                return descriptor.get;
              };
              const assertNoOwn = (object, names, label) => {
                for (const name of names) {
                  assert(!own(object, name), `${label}.${name} should not be own before use`);
                  assert(!Object.keys(object).includes(name), `${label}.${name} should not be enumerable own`);
                }
              };
              const assertStaysInherited = (object, names, label) => {
                for (const name of names) {
                  const before = object[name];
                  assert(!own(object, name), `${label}.${name} should not be own after read`);
                  assert(delete object[name], `${label}.${name} delete`);
                  object[name] = "shadow";
                  assert(object[name] === before, `${label}.${name} after assignment`);
                  assert(!own(object, name), `${label}.${name} should not become own`);
                }
              };

              const ns = "http://www.w3.org/2000/svg";
              const rect = document.createElementNS(ns, "rect");
              const path = document.createElementNS(ns, "path");
              const text = document.createElementNS(ns, "text");
              const pattern = document.createElementNS(ns, "pattern");
              const linear = document.createElementNS(ns, "linearGradient");
              const radial = document.createElementNS(ns, "radialGradient");

              const transform = accessor(SVGGraphicsElement.prototype, "transform");
              const pathLength = accessor(SVGGeometryElement.prototype, "pathLength");
              const textLength = accessor(SVGTextContentElement.prototype, "textLength");
              const lengthAdjust = accessor(SVGTextContentElement.prototype, "lengthAdjust");
              const textX = accessor(SVGTextPositioningElement.prototype, "x");
              for (const name of ["y", "dx", "dy", "rotate"]) {
                accessor(SVGTextPositioningElement.prototype, name);
              }
              const patternTransform = accessor(SVGPatternElement.prototype, "patternTransform");
              const gradientTransform = accessor(SVGGradientElement.prototype, "gradientTransform");
              const rectX = accessor(SVGRectElement.prototype, "x");
              for (const name of ["y", "width", "height", "rx", "ry"]) {
                accessor(SVGRectElement.prototype, name);
              }

              assert(!own(SVGRectElement.prototype, "pathLength"), "pathLength inherited by SVGRectElement");
              assert(!own(SVGRectElement.prototype, "transform"), "transform inherited by SVGRectElement");
              assert(!own(SVGTextElement.prototype, "x"), "x inherited by SVGTextElement");
              assert(!own(SVGLinearGradientElement.prototype, "gradientTransform"),
                "gradientTransform inherited by SVGLinearGradientElement");

              assertNoOwn(rect, ["x", "y", "width", "height", "rx", "ry", "pathLength", "transform"], "rect");
              assertNoOwn(path, ["pathLength", "transform"], "path");
              assertNoOwn(text, ["textLength", "lengthAdjust", "x", "y", "dx", "dy", "rotate", "transform"], "text");
              assertNoOwn(pattern, ["patternTransform"], "pattern");
              assertNoOwn(linear, ["gradientTransform"], "linearGradient");
              assertNoOwn(radial, ["gradientTransform"], "radialGradient");

              rect.setAttribute("x", "13");
              path.setAttribute("pathLength", "7");
              text.setAttribute("x", "1 2");
              pattern.setAttribute("patternTransform", "translate(3)");
              linear.setAttribute("gradientTransform", "scale(2)");

              assert(rectX.call(rect) === rect.x, "rect x getter identity");
              assert(pathLength.call(path) === path.pathLength, "pathLength getter identity");
              assert(transform.call(rect) === rect.transform, "transform getter identity");
              assert(textLength.call(text) === text.textLength, "textLength getter identity");
              assert(lengthAdjust.call(text) === text.lengthAdjust, "lengthAdjust getter identity");
              assert(textX.call(text) === text.x, "text x getter identity");
              assert(patternTransform.call(pattern) === pattern.patternTransform, "patternTransform getter identity");
              assert(gradientTransform.call(linear) === linear.gradientTransform, "gradientTransform getter identity");

              assert(rect.x.baseVal.value === 13, "rect x reflects attribute");
              const liveLength = path.pathLength;
              assert(liveLength.baseVal === 7, "pathLength reflects attribute");
              liveLength.baseVal = 12.5;
              assert(path.getAttribute("pathLength") === "12.5" && liveLength.animVal === 12.5,
                "pathLength writes update both attribute and live number");
              path.setAttribute("pathLength", "0.123456789");
              assert(liveLength.baseVal === Math.fround(0.123456789), "pathLength rounds to float");
              path.setAttribute("pathLength", "1e100");
              assert(liveLength.animVal === 0, "overflowing pathLength uses the initial value");
              path.removeAttribute("pathLength");
              assert(liveLength.baseVal === 0, "removed pathLength resets the live value");
              assert(text.x.baseVal.numberOfItems === 2, "text x reflects list");
              assert(pattern.patternTransform.baseVal.numberOfItems === 1, "pattern transform reflects list");
              assert(linear.gradientTransform.baseVal.numberOfItems === 1, "linear gradient transform reflects list");
              assert(radial.gradientTransform.baseVal.numberOfItems === 0, "radial gradient default transform");

              assertStaysInherited(rect, ["x", "y", "width", "height", "rx", "ry", "pathLength", "transform"], "rect");
              assertStaysInherited(text, ["textLength", "lengthAdjust", "x", "y", "dx", "dy", "rotate"], "text");
              assertStaysInherited(pattern, ["patternTransform"], "pattern");
              assertStaysInherited(linear, ["gradientTransform"], "linearGradient");
              return "ok";
            })()
            "#,
        )
        .expect("SVG specialized accessor prototype probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn borrowed_svg_list_getters_keep_items_in_the_owner_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-point-list-getters-keep-items-in-the-owner-realm.test/",
    );
    let result = vm.eval(r#"
        (() => {
          document.body.innerHTML = '<iframe></iframe>';
          const w = document.querySelector('iframe').contentWindow;
          const text = w.document.createElementNS('http://www.w3.org/2000/svg', 'text');
          for (const [key, proto, ctor] of [['x', SVGLengthList.prototype, w.SVGLength],
                                           ['rotate', SVGNumberList.prototype, w.SVGNumber]]) {
            const list = text[key].baseVal;
            text.setAttribute(key, '3 7');
            const item = proto.getItem.call(list, 1);
            if (!(item instanceof ctor) || item.value !== 7 || item !== list.getItem(1)) return false;
          }
          for (const [tag, iface] of [['polygon', SVGPolygonElement], ['polyline', SVGPolylineElement]]) {
            for (const key of ['points', 'animatedPoints']) {
              const shape = w.document.createElementNS('http://www.w3.org/2000/svg', tag);
              shape.setAttribute('points', '3,4');
              const get = Object.getOwnPropertyDescriptor(iface.prototype, key).get;
              const list = get.call(shape);
              if (shape[key] !== list || !(list instanceof w.SVGPointList) ||
                  !(list.getItem(0) instanceof w.DOMPoint)) return false;
              shape.setAttribute('points', '5,6 7,8');
              const second = SVGPointList.prototype.getItem.call(list, 1);
              if (!(second instanceof w.DOMPoint) || second.x !== 7 ||
                  list !== get.call(shape) || list.getItem(1) !== second) return false;
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_length_lists_keep_independent_attribute_owners_after_resync() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const text = document.createElementNS('http://www.w3.org/2000/svg', 'text');
        text.setAttribute('x', '1 2');
        text.setAttribute('y', '3 4');
        const x = text.x.baseVal;
        const y = text.y.baseVal;
        text.setAttribute('y', '5 6');
        if (y.getItem(1).value !== 6) return 'sync';
        x.getItem(0).value = 7;
        if (text.getAttribute('y') !== '5 6') return 'crossed write';
        const copy = text.cloneNode(false);
        if (copy.x.baseVal.getItem(0).value !== 7) return 'writeback';
        text.removeAttribute('x');
        if (x.numberOfItems !== 0 || y.numberOfItems !== 2) return 'remove';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_value_list_insertions_copy_attached_items_and_preserve_units() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-value-list-insertions-copy-attached-items-and-preserve-units.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const create = name => document.createElementNS("http://www.w3.org/2000/svg", name);
          for (const name of ["x", "rotate", "points"]) {
            const shape = name === "points" ? "polygon" : "text";
            const a = create(shape), b = create(shape);
            a.setAttribute(name, name === "points" ? "10,20" : name === "x" ? "10px" : "10");
            const list = element => name === "points" ? element.points : element[name].baseVal;
            const source = list(a), target = list(b);
            const item = source.getItem(0);
            const copy = target.appendItem(item);
            if (copy === item || copy !== target.getItem(0) || source.getItem(0) !== item) return false;
            if (name === "x" && copy.valueAsString !== "10px") return false;
            const key = name === "points" ? "x" : "value";
            const before = b.getAttribute(name);
            item[key] = 15;
            if (copy[key] !== 10 || b.getAttribute(name) !== before) return false;
            if (target.initialize(source.removeItem(0)) !== item) return false;
          }
          const rect = create("rect");
          rect.setAttribute("width", "20px");
          const width = rect.width.baseVal;
          const inserted = create("text").x.baseVal.appendItem(width);
          inserted.value = 25;
          return inserted !== width && width.value === 20;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_length_copies_preserve_native_units_and_webidl_precision() {
    let mut vm = new_storage_html_test_vm("https://svg-length-units.test/");
    let result = vm.eval(r#"
        (() => {
          const create = name => document.createElementNS("http://www.w3.org/2000/svg", name);
          const rect = create("rect"), text = create("text");
          const source = rect.x.baseVal;
          const list = text.x.baseVal;
          for (const suffix of ["ch", "rem", "lh", "rlh", "cap", "ic", "q", "vw", "vh", "vmin", "vmax"]) {
            source.valueAsString = "0.125" + suffix;
            const copy = list.initialize(source);
            if (source.unitType !== SVGLength.SVG_LENGTHTYPE_UNKNOWN ||
                rect.getAttribute("x") !== "0.125" + suffix ||
                copy === source || copy.valueAsString !== source.valueAsString ||
                copy.unitType !== SVGLength.SVG_LENGTHTYPE_UNKNOWN)
              return "copy " + suffix;
            copy.valueInSpecifiedUnits = 0.1;
            if (text.getAttribute("x") !== "0.1" + suffix ||
                text.x.animVal.getItem(0).valueAsString !== "0.1" + suffix)
              return "reflect " + suffix;
          }
          for (const code of [0, 11, 20]) {
            try { source.newValueSpecifiedUnits(code, 3); return "accepted " + code; }
            catch (e) { if (e.name !== "NotSupportedError") throw e; }
          }
          source.newValueSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX, 0.1);
          if (rect.getAttribute("x") !== "0.1px" || source.valueAsString !== "0.1px")
            return "float reflection";

          // Parsing the shortest float text 0.03in as a double before
          // multiplying by 96 would round the user value one ULP higher.
          const expected = Math.fround(Math.fround(0.03) * 96);
          const unit = SVGLength.SVG_LENGTHTYPE_IN;
          for (const el of [rect, text]) el.setAttribute("x", "0.03in");
          const item = list.getItem(0);
          const animated = text.x.animVal;
          source.newValueSpecifiedUnits(unit, 0.03);
          item.newValueSpecifiedUnits(unit, 0.03);
          const copy = text.y.baseVal.appendItem(item);
          for (const length of [source, rect.x.animVal, item, animated.getItem(0), copy, text.y.animVal.getItem(0)]) {
            if (length.value !== expected || length.valueAsString !== "0.03in" || length.unitType !== unit)
              return "numeric precision " + length.value;
          }
          if (text.getAttribute("y") !== "0.03in") return "copy reflection";
          rect.setAttribute("x", "12ch");
          if (source.valueAsString !== "12ch" || rect.x.animVal.valueAsString !== "12ch")
            return "attribute replacement";
          rect.removeAttribute("x");
          if (source.valueAsString !== "0") return "restore descriptor default";
          item.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX);
          return copy.valueAsString === "0.03in" ? "ok" : "aliased";
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_owner_svg_element_tracks_the_nearest_svg_fragment_root() {
    let mut vm = new_parsed_test_vm(
        "https://svg-owner-element.test/",
        r#"<!doctype html><html><body><div id="container">
          <svg id="outer">
            <g><circle id="circle"></circle><svg id="inner"><rect id="rect"></rect></svg></g>
            <foreignObject><svg id="foreign-svg"><svg id="foreign-inner"></svg></svg></foreignObject>
          </svg>
        </div></body></html>"#,
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const outer = document.querySelector("#outer");
              const circle = document.querySelector("#circle");
              const inner = document.querySelector("#inner");
              const rect = document.querySelector("#rect");
              const foreignSvg = document.querySelector("#foreign-svg");
              const foreignInner = document.querySelector("#foreign-inner");

              assert(outer.ownerSVGElement === null, "outer SVG");
              assert(circle.ownerSVGElement === outer, "descendant of outer SVG");
              assert(inner.ownerSVGElement === outer, "nested SVG");
              assert(rect.ownerSVGElement === inner, "descendant of nested SVG");
              assert(foreignSvg.ownerSVGElement === null, "foreignObject starts a new SVG fragment");
              assert(foreignInner.ownerSVGElement === foreignSvg, "nested foreignObject SVG");

              const foreignObject = foreignSvg.parentNode;
              const foreignCircle = foreignObject.appendChild(document.createElementNS(ns, "circle"));
              const foreignGroup = foreignObject.appendChild(document.createElementNS(ns, "g"));
              const groupedSvg = foreignGroup.appendChild(document.createElementNS(ns, "svg"));
              const htmlParent = foreignObject.appendChild(document.createElement("div"));
              const htmlCircle = htmlParent.appendChild(document.createElementNS(ns, "circle"));
              const htmlSvg = htmlParent.appendChild(document.createElementNS(ns, "svg"));
              const shadow = htmlParent.attachShadow({mode: "open"});
              const shadowCircle = shadow.appendChild(document.createElementNS(ns, "circle"));
              const shadowSvg = shadow.appendChild(document.createElementNS(ns, "svg"));
              assert(foreignCircle.ownerSVGElement === outer, "non-root SVG crosses foreignObject");
              assert(groupedSvg.ownerSVGElement === outer, "only direct foreignObject roots are outermost");
              assert(htmlCircle.ownerSVGElement === outer, "non-root SVG crosses HTML ancestors");
              assert(htmlSvg.ownerSVGElement === null, "SVG with HTML parent is outermost");
              assert(shadowCircle.ownerSVGElement === outer, "non-root SVG resolves through a shadow host");
              assert(shadowSvg.ownerSVGElement === null, "SVG with a shadow root parent is outermost");

              document.querySelector("#container").remove();
              assert(circle.ownerSVGElement === outer, "detached outer SVG descendant");
              assert(inner.ownerSVGElement === outer, "detached nested SVG");
              assert(rect.ownerSVGElement === inner, "detached nested SVG descendant");
              assert(htmlCircle.ownerSVGElement === outer, "detached non-root SVG crosses HTML ancestors");
              assert(shadowCircle.ownerSVGElement === outer, "detached shadow SVG descendant");

              const standalone = document.createElementNS(ns, "ellipse");
              assert(standalone.ownerSVGElement === null, "standalone SVG element");

              const svgDocument = document.implementation.createDocument(ns, "svg", null);
              const documentRoot = svgDocument.documentElement;
              const documentRect = svgDocument.createElementNS(ns, "rect");
              documentRoot.append(documentRect);
              assert(documentRoot.ownerSVGElement === null, "SVG document root");
              assert(documentRect.ownerSVGElement === documentRoot, "SVG document child");

              const descriptor = Object.getOwnPropertyDescriptor(
                SVGElement.prototype,
                "ownerSVGElement",
              );
              assert(typeof descriptor.get === "function", "prototype getter");
              assert(descriptor.enumerable && descriptor.configurable, "getter flags");
              let incompatibleReceiver = false;
              try {
                descriptor.get.call(document.body);
              } catch (error) {
                incompatibleReceiver = error instanceof TypeError;
              }
              assert(incompatibleReceiver, "incompatible receiver");
              return "ok";
            })()
            "##,
        )
        .expect("SVG ownerSVGElement probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_geometry_queries_use_computed_paths_live_tree_and_kurbo_bounds() {
    let mut vm = new_parsed_test_vm(
        "https://svg-geometry-wiring.test/",
        r##"<!doctype html>
        <style>#css_path { d: path("M 0 0 t 0 100"); }</style>
        <svg xmlns="http://www.w3.org/2000/svg">
          <defs><rect id="definition" x="10" y="20" width="30" height="40"/></defs>
          <path id="css_path"/>
          <circle id="circle" cx="50" cy="50" r="5"/>
          <ellipse id="ellipse_rx_invalid" cx="1" cy="12" rx="-5" ry="10"/>
          <ellipse id="ellipse_ry_invalid" cx="6" cy="2" rx="5" ry="-10"/>
          <g id="aggregate">
            <path id="move" d="M 40 20 h0"/>
            <rect id="aggregate_rect" x="50" y="50" width="50" height="50"/>
          </g>
          <g id="child_transform"><rect x="1" y="2" width="3" height="4" transform="translate(10 20)"/></g>
          <g id="own_transform" transform="translate(100 200)"><rect x="1" y="2" width="3" height="4"/></g>
          <g style="display:none"><rect id="hidden_child" x="10" y="20" width="30" height="40"/></g>
          <rect id="hidden" x="10" y="20" width="30" height="40" display="none"/>
          <image id="image_box" x="2" y="3" width="4" height="5"/>
          <foreignObject id="foreign_box" x="6" y="7" width="8" height="9"/>
          <use id="use_box" href="#definition" x="5" y="7"/>
          <text y="180" font-size="100" font-family="Ahem" transform="translate(0 -100)">X<tspan id="span">X</tspan></text>
        </svg>"##,
    );
    vm._context_host.borrow().register_layout_test_font(
        "Ahem",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf"
        ))
        .to_vec(),
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const byId = id => document.getElementById(id);
              const clean = value => Math.abs(value - Math.round(value)) < 1e-12
                ? Math.round(value)
                : value;
              const box = id => {
                const value = byId(id).getBBox();
                return [value.x, value.y, value.width, value.height].map(clean);
              };
              const before = box("aggregate");
              const rect = byId("aggregate_rect");
              rect.remove();
              const afterRemove = box("aggregate");
              byId("aggregate").appendChild(rect);
              return JSON.stringify({
                cssLength: byId("css_path").getTotalLength(),
                circleRadius: byId("circle").r.baseVal.value,
                circleLength: Math.round(byId("circle").getTotalLength()),
                move: box("move"),
                aggregate: before,
                afterRemove,
                afterAppend: box("aggregate"),
                childTransform: box("child_transform"),
                ownTransform: box("own_transform"),
                hidden: box("hidden"),
                hiddenChild: box("hidden_child"),
                definition: box("definition"),
                image: box("image_box"),
                foreign: box("foreign_box"),
                use: box("use_box"),
                ellipseRxInvalid: box("ellipse_rx_invalid"),
                ellipseRyInvalid: box("ellipse_ry_invalid"),
                tspan: box("span"),
                foreignInterface: byId("foreign_box") instanceof SVGForeignObjectElement,
                tspanInterface: byId("span") instanceof SVGTSpanElement,
                tspanHasBBox: typeof byId("span").getBBox === "function"
              });
            })()
            "#,
        )
        .expect("SVG geometry wiring probe should evaluate");

    assert_eq!(
        result,
        r#"{"cssLength":100,"circleRadius":5,"circleLength":31,"move":[40,20,0,0],"aggregate":[40,20,60,80],"afterRemove":[40,20,0,0],"afterAppend":[40,20,60,80],"childTransform":[11,22,3,4],"ownTransform":[1,2,3,4],"hidden":[0,0,0,0],"hiddenChild":[0,0,0,0],"definition":[0,0,0,0],"image":[2,3,4,5],"foreign":[6,7,8,9],"use":[15,27,30,40],"ellipseRxInvalid":[-9,2,20,20],"ellipseRyInvalid":[1,-3,10,10],"tspan":[100,100,100,100],"foreignInterface":true,"tspanInterface":true,"tspanHasBBox":true}"#,
    );
}

#[test]
fn transform_list_writes_preserve_functions_and_rotation_centers() {
    let mut vm = new_storage_html_test_vm(
        "https://transform-list-writes-preserve-functions-and-rotation-centers.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const g = document.createElementNS('http://www.w3.org/2000/svg', 'g');
          g.setAttribute('transform', 'translate(3 5) rotate(60 4 2) scale(2 3)');
          const list = g.transform.baseVal;
          list.getItem(0).setTranslate(9, 8);
          if (g.getAttribute('transform') !== 'translate(9 8) rotate(60 4 2) scale(2 3)') return false;
          list.getItem(1).setRotate(90, 8, 4);
          list.getItem(2).setSkewX(30);
          const reflected = g.getAttribute('transform');
          if (reflected !== 'translate(9 8) rotate(90 8 4) skewX(30)') return false;
          const copy = g.cloneNode(false).transform.baseVal;
          if (copy.getItem(1).matrix.e !== list.getItem(1).matrix.e) return false;
          list.getItem(0).matrix.b = 4;
          list.getItem(2).setScale(2, 2);
          return g.getAttribute('transform') === 'matrix(1 4 0 1 9 8) rotate(90 8 4) scale(2 2)';
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn borrowed_transform_list_methods_create_values_in_the_list_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-transform-list-methods-create-values-in-the-list-realm.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const frame = document.createElement('iframe');
          document.body.append(frame);
          function check(owner, caller) {
            const g = owner.document.createElementNS('http://www.w3.org/2000/svg', 'g');
            g.setAttribute('transform', 'translate(3 5) scale(2)');
            const list = g.transform.baseVal;
            const proto = caller.SVGTransformList.prototype;
            const first = proto.getItem.call(list, 0);
            if (!(first instanceof owner.SVGTransform) || !(first.matrix instanceof owner.SVGMatrix) ||
                first.matrix.e !== 3 || first !== list.getItem(0)) return false;
            const svg = caller.document.createElementNS('http://www.w3.org/2000/svg', 'svg');
            const matrix = svg.createSVGMatrix();
            matrix.e = 7;
            const value = proto.createSVGTransformFromMatrix.call(list, matrix);
            if (!(value instanceof owner.SVGTransform) || !(value.matrix instanceof owner.SVGMatrix) ||
                value.matrix.e !== 7 || list.numberOfItems !== 2) return false;
            const merged = proto.consolidate.call(list);
            return merged instanceof owner.SVGTransform && merged.matrix instanceof owner.SVGMatrix &&
              list.numberOfItems === 1 && list.getItem(0) instanceof owner.SVGTransform &&
              list.getItem(0).matrix.e === 3 &&
              merged.matrix.a === 2 && merged.matrix.e === 3 && merged.matrix.f === 5;
          }
          return check(window, frame.contentWindow) && check(frame.contentWindow, window);
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_transform_operations_update_the_same_matrix_object() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-transform-operations-update-the-same-matrix-object.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const ns = "http://www.w3.org/2000/svg";
          const root = document.createElementNS(ns, "svg");
          const target = document.createElementNS(ns, "g");
          target.setAttribute("transform", "scale(2)");
          for (const transform of [root.createSVGTransform(), target.transform.baseVal.getItem(0)]) {
            const matrix = transform.matrix;
            transform.setTranslate(4, 7);
            if (matrix !== transform.matrix || matrix.e !== 4 || matrix.f !== 7) return false;
            transform.setScale(2, 3);
            if (matrix.a !== 2 || matrix.d !== 3 || matrix.e !== 0 || matrix.f !== 0) return false;
            transform.setRotate(90, 0, 0);
            if (matrix !== transform.matrix || matrix.b !== 1 || matrix.c !== -1) return false;
            const source = root.createSVGMatrix();
            source.e = 11;
            transform.setMatrix(source);
            source.e = 20;
            if (matrix === source || matrix.e !== 11 || matrix !== transform.matrix) return false;
            try { transform.setTranslate(1, Symbol()); return false; }
            catch (error) { if (error.name !== "TypeError" || matrix.e !== 11) return false; }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn wrapped_transform_mutations_reflect_on_the_original_owner() {
    let mut vm = new_storage_html_test_vm(
        "https://wrapped-transform-mutations-reflect-on-the-original-owner.test/",
    );
    vm.eval(
        r#"
globalThis.transformOwner = document.createElementNS('http://www.w3.org/2000/svg', 'g');
transformOwner.setAttribute('transform', 'translate(1 2)');
globalThis.nativeItem = transformOwner.transform.baseVal.getItem(0);
"#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "nativeItem").into())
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
    let result = vm
        .eval(
            r#"
        (() => {
          wrapped.setTranslate(12, 14);
          const copy = transformOwner.cloneNode(false);
          const result = copy.transform.baseVal.getItem(0);
          return wrapped.matrix === nativeItem.matrix && result.matrix.e === 12 &&
            result.matrix.f === 14;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_path_errors_keep_valid_prefix_and_positive_zero_length() {
    let mut vm = new_parsed_test_vm(
        "https://svg-path-error-handling.test/",
        r##"<!doctype html>
        <svg xmlns="http://www.w3.org/2000/svg">
          <path id="invalid" d="M 10 10 L 30 10 X 50 10"/>
          <path id="empty" d=""/>
          <path id="none" d="none"/>
          <path id="missing_move" d="L 20 20"/>
        </svg>"##,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const byId = id => document.getElementById(id);
              const invalid = byId("invalid");
              const length = invalid.getTotalLength();
              const end = invalid.getPointAtLength(length);
              invalid.style.d = 'none';
              const hidden = invalid.getTotalLength();
              invalid.style.removeProperty('d');
              return JSON.stringify({
                length,
                end: [end.x, end.y],
                hidden,
                restored: invalid.getTotalLength(),
                attribute: invalid.getAttribute('d'),
                emptyIsPositiveZero: Object.is(byId("empty").getTotalLength(), 0),
                noneIsPositiveZero: Object.is(byId("none").getTotalLength(), 0),
                missingMoveIsPositiveZero: Object.is(
                  byId("missing_move").getTotalLength(),
                  0,
                ),
              });
            })()
            "#,
        )
        .expect("SVG path error handling probe should evaluate");

    assert_eq!(
        result,
        r#"{"length":20,"end":[30,10],"hidden":0,"restored":20,"attribute":"M 10 10 L 30 10 X 50 10","emptyIsPositiveZero":true,"noneIsPositiveZero":true,"missingMoveIsPositiveZero":true}"#,
    );
}

#[test]
fn element_methods_and_dataset_live_on_owner_prototypes() {
    let mut vm = new_storage_test_vm("https://example.com/");

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) {
                  throw new Error(message);
                }
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const method = (prototype, name, length, enumerable) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} missing on prototype`);
                assert(typeof descriptor.value === "function", `${name} method`);
                assert(descriptor.value.length === length, `${name} length`);
                assert(descriptor.enumerable === enumerable, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
                assert(descriptor.writable === true, `${name} writable`);
              };
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} missing on prototype`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(descriptor.set === undefined, `${name} readonly`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              const elementMethods = new Map([
                ["getBoundingClientRect", 0],
                ["getClientRects", 0],
                ["hasAttribute", 1],
                ["hasAttributeNS", 2],
                ["getAttribute", 1],
                ["getAttributeNS", 2],
                ["setAttribute", 2],
                ["setAttributeNS", 3],
                ["removeAttribute", 1],
                ["removeAttributeNS", 2],
                ["closest", 1],
                ["getElementsByTagName", 1],
                ["getElementsByTagNameNS", 2],
                ["getElementsByClassName", 1],
                ["getAttributeNames", 0],
                ["hasAttributes", 0],
                ["toggleAttribute", 1]
              ]);
              for (const [name, length] of elementMethods) {
                method(Element.prototype, name, length, true);
              }
              method(Element.prototype, "getElementsByName", 1, false);

              const extendedMethods = new Map([
                ["getAttributeNode", 1],
                ["getAttributeNodeNS", 2],
                ["setAttributeNode", 1],
                ["setAttributeNodeNS", 1],
                ["removeAttributeNode", 1],
                ["insertAdjacentElement", 2],
                ["insertAdjacentText", 2],
                ["insertAdjacentHTML", 2]
              ]);
              for (const [name, length] of extendedMethods) {
                method(Element.prototype, name, length, true);
              }

              const actionMethods = [
                "focus",
                "blur",
                "click",
                "showPopover",
                "hidePopover",
                "togglePopover"
              ];
              for (const name of actionMethods) {
                method(HTMLElement.prototype, name, 0, true);
                assert(!own(Element.prototype, name), `${name} should not live on Element.prototype`);
              }
              method(HTMLElement.prototype, "scrollIntoViewIfNeeded", 0, false);

              for (const prototype of [HTMLElement.prototype, SVGElement.prototype, MathMLElement.prototype]) {
                accessor(prototype, "dataset");
              }
              assert(!own(Element.prototype, "dataset"), "dataset duplicated on Element.prototype");

              const host = document.createElement("section");
              host.innerHTML = '<p id="child" class="item" name="field"></p>';
              const child = host.firstElementChild;

              for (const name of elementMethods.keys()) {
                assert(!own(child, name), `${name} should not be own on child`);
              }
              for (const name of Array.from(extendedMethods.keys()).concat(actionMethods, ["getElementsByName", "scrollIntoViewIfNeeded", "dataset"])) {
                assert(!own(child, name), `${name} should not be own on child`);
              }

              child.setAttribute("data-token", "one");
              child.setAttributeNS("urn:test", "t:flag", "yes");
              assert(child.getAttribute("data-token") === "one", "getAttribute behavior");
              assert(child.getAttributeNS("urn:test", "flag") === "yes", "getAttributeNS behavior");
              assert(child.hasAttribute("data-token") && child.hasAttributeNS("urn:test", "flag"), "hasAttribute behavior");
              assert(child.getAttributeNames().includes("data-token"), "getAttributeNames behavior");
              assert(child.hasAttributes(), "hasAttributes behavior");
              assert(child.toggleAttribute("hidden") === true && child.hasAttribute("hidden"), "toggleAttribute behavior");
              child.removeAttribute("hidden");
              child.removeAttributeNS("urn:test", "flag");
              assert(!child.hasAttribute("hidden") && !child.hasAttributeNS("urn:test", "flag"), "removeAttribute behavior");
              assert(host.getElementsByTagName("p").length === 1, "getElementsByTagName behavior");
              assert(host.getElementsByClassName("item").length === 1, "getElementsByClassName behavior");
              assert(host.getElementsByName("field").length === 1, "getElementsByName behavior");
              assert(child.closest("section") === host, "closest behavior");

              const attr = document.createAttribute("data-node");
              attr.value = "node";
              child.setAttributeNode(attr);
              assert(child.getAttributeNode("data-node") === attr, "attributeNode behavior");
              child.insertAdjacentText("beforeend", "txt");
              child.insertAdjacentHTML("beforeend", "<span></span>");
              assert(child.textContent === "txt" && child.lastElementChild.localName === "span", "insertAdjacent behavior");

              child.dataset.fooBar = "baz";
              assert(child.getAttribute("data-foo-bar") === "baz", "html dataset behavior");
              const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
              assert(!own(svg, "dataset"), "dataset should not be own on svg");
              svg.dataset.iconName = "home";
              assert(svg.getAttribute("data-icon-name") === "home", "svg dataset behavior");

              const fragment = document.createDocumentFragment();
              const fragmentChild = document.createElement("a");
              fragmentChild.className = "fragment-link";
              fragmentChild.setAttribute("name", "fragment-name");
              fragmentChild.id = "fragment-id";
              fragment.appendChild(fragmentChild);
              method(Document.prototype, "getElementById", 1, true);
              method(DocumentFragment.prototype, "getElementById", 1, true);
              assert(!own(document, "getElementById"), "getElementById should not be own on document");
              assert(!own(fragment, "getElementById"), "getElementById should not be own on fragment");
              method(DocumentFragment.prototype, "getElementsByTagName", 1, false);
              method(ShadowRoot.prototype, "getElementsByTagName", 1, false);
              assert(!own(fragment, "getElementsByTagName"), "getElementsByTagName should not be own on fragment");
              assert(fragment.getElementById("fragment-id") === fragmentChild, "fragment getElementById behavior");
              assert(fragment.getElementsByTagName("a").length === 1, "fragment getElementsByTagName behavior");
              assert(fragment.getElementsByClassName("fragment-link").length === 1, "fragment getElementsByClassName behavior");
              assert(fragment.getElementsByName("fragment-name").length === 1, "fragment getElementsByName behavior");

              const shadowHost = document.createElement("div");
              const shadowRoot = shadowHost.attachShadow({ mode: "open" });
              shadowRoot.innerHTML = '<a id="shadow-id" class="shadow-link" name="shadow-name"></a>';
              assert(!own(shadowRoot, "getElementById"), "getElementById should not be own on shadow root");
              assert(!own(shadowRoot, "getElementsByTagName"), "getElementsByTagName should not be own on shadow root");
              assert(shadowRoot.getElementById("shadow-id")?.localName === "a", "shadow getElementById behavior");
              assert(shadowRoot.getElementsByTagName("a").length === 1, "shadow getElementsByTagName behavior");
              assert(shadowRoot.getElementsByClassName("shadow-link").length === 1, "shadow getElementsByClassName behavior");
              assert(shadowRoot.getElementsByName("shadow-name").length === 1, "shadow getElementsByName behavior");

              return "ok";
            })()
            "#,
        )
        .expect("Element methods and dataset prototype probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_historical_interfaces_keep_current_element_constructors_only() {
    let mut vm = new_parsed_test_vm(
        "https://svg-historical-interfaces.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const interfaces = [
                ["clipPath", "SVGClipPathElement"],
                ["filter", "SVGFilterElement"],
                ["mask", "SVGMaskElement"],
                ["view", "SVGViewElement"],
              ];
              const removedUnitTypeConstants = [
                "SVG_UNIT_TYPE_UNKNOWN",
                "SVG_UNIT_TYPE_USERSPACEONUSE",
                "SVG_UNIT_TYPE_OBJECTBOUNDINGBOX",
              ];

              for (const [localName, interfaceName] of interfaces) {
                const constructor = globalThis[interfaceName];
                assert(typeof constructor === "function", `${interfaceName} constructor`);
                assert(Object.getPrototypeOf(constructor.prototype) === SVGElement.prototype,
                  `${interfaceName} prototype parent`);
                assert(document.createElementNS(ns, localName) instanceof constructor,
                  `${localName} interface`);
                for (const constant of removedUnitTypeConstants) {
                  assert(!(constant in constructor), `${interfaceName}.${constant} removed`);
                }
              }

              assert(!("viewTarget" in SVGViewElement.prototype),
                "SVGViewElement.prototype.viewTarget removed");
              return "ok";
            })()
            "#,
        )
        .expect("SVG historical interface probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_matrix_component_writes_update_the_transform_and_owner() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-matrix-component-writes-update-the-transform-and-owner.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const g = document.createElementNS('http://www.w3.org/2000/svg', 'g');
          g.setAttribute('transform', 'rotate(20 1 4)');
          const list = g.transform.baseVal;
          const item = list.getItem(0);
          const matrix = item.matrix;
          matrix.e = 12;
          if (item.type !== SVGTransform.SVG_TRANSFORM_MATRIX || item.angle !== 0 ||
              item.matrix !== matrix || g.cloneNode(false).transform.baseVal.getItem(0).matrix.e !== 12) return false;
          const animated = g.transform.animVal.getItem(0).matrix;
          try { animated.e = 76; return false; } catch (e) {
            if (e.name !== 'NoModificationAllowedError') return false;
          }
          matrix.f = { valueOf() { g.setAttribute('transform', 'scale(5 6)'); return 3; } };
          const copy = g.cloneNode(false).transform.baseVal[0];
          if (list[0] !== item || item.matrix !== matrix || matrix.f !== 3 ||
              copy.type !== SVGTransform.SVG_TRANSFORM_MATRIX ||
              copy.matrix.a !== 5 || copy.matrix.d !== 6 || copy.matrix.f !== 3) return false;
          const reflected = g.getAttribute('transform');
          const standalone = document.createElementNS(g.namespaceURI, 'svg').createSVGMatrix();
          standalone.a = 7;
          return standalone.a === 7 && g.getAttribute('transform') === reflected;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_animated_enumerations_reflect_typed_content_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-enumerations.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const unitUser = SVGUnitTypes.SVG_UNIT_TYPE_USERSPACEONUSE;
              const unitBox = SVGUnitTypes.SVG_UNIT_TYPE_OBJECTBOUNDINGBOX;
              const cases = [
                ["clipPath", "SVGClipPathElement", "clipPathUnits", unitUser, unitBox, "objectBoundingBox", 3],
                ["filter", "SVGFilterElement", "filterUnits", unitBox, unitUser, "userSpaceOnUse", 3],
                ["filter", "SVGFilterElement", "primitiveUnits", unitUser, unitBox, "objectBoundingBox", 3],
                ["linearGradient", "SVGGradientElement", "gradientUnits", unitBox, unitUser, "userSpaceOnUse", 3],
                ["linearGradient", "SVGGradientElement", "spreadMethod", SVGGradientElement.SVG_SPREADMETHOD_PAD, SVGGradientElement.SVG_SPREADMETHOD_REPEAT, "repeat", 4],
                ["mask", "SVGMaskElement", "maskUnits", unitBox, unitUser, "userSpaceOnUse", 3],
                ["mask", "SVGMaskElement", "maskContentUnits", unitUser, unitBox, "objectBoundingBox", 3],
                ["pattern", "SVGPatternElement", "patternUnits", unitBox, unitUser, "userSpaceOnUse", 3],
                ["pattern", "SVGPatternElement", "patternContentUnits", unitUser, unitBox, "objectBoundingBox", 3],
                ["text", "SVGTextContentElement", "lengthAdjust", SVGTextContentElement.LENGTHADJUST_SPACING, SVGTextContentElement.LENGTHADJUST_SPACINGANDGLYPHS, "spacingAndGlyphs", 3],
              ];

              assert(typeof SVGUnitTypes === "function", "SVGUnitTypes interface");
              for (const [name, value] of [
                ["SVG_UNIT_TYPE_UNKNOWN", 0],
                ["SVG_UNIT_TYPE_USERSPACEONUSE", 1],
                ["SVG_UNIT_TYPE_OBJECTBOUNDINGBOX", 2],
              ]) {
                assert(SVGUnitTypes[name] === value, `SVGUnitTypes.${name}`);
                assert(SVGUnitTypes.prototype[name] === value, `SVGUnitTypes.prototype.${name}`);
              }
              let illegalConstructor = false;
              try {
                new SVGUnitTypes();
              } catch (error) {
                illegalConstructor = error instanceof TypeError;
              }
              assert(illegalConstructor, "SVGUnitTypes illegal constructor");

              for (const [tag, interfaceName, property, initial, alternate, serialized, invalid] of cases) {
                const element = document.createElementNS(ns, tag);
                const animated = element[property];
                assert(animated instanceof SVGAnimatedEnumeration, `${property} interface`);
                assert(element[property] === animated, `${property} SameObject`);
                assert(animated.baseVal === initial && animated.animVal === initial,
                  `${property} initial value`);

                element.setAttribute(property, serialized);
                assert(animated.baseVal === alternate && animated.animVal === alternate,
                  `${property} content attribute update`);
                element.setAttribute(property, "invalid");
                assert(animated.baseVal === initial, `${property} invalid content attribute`);
                element.removeAttribute(property);
                assert(animated.baseVal === initial, `${property} removed content attribute`);

                animated.baseVal = alternate;
                assert(element.getAttribute(property) === serialized, `${property} reflected value`);
                assert(animated.baseVal === alternate && animated.animVal === alternate,
                  `${property} reflected enumeration`);
                let rejected = false;
                try {
                  animated.baseVal = invalid;
                } catch (error) {
                  rejected = error instanceof TypeError;
                }
                assert(rejected, `${property} invalid IDL value`);
                assert(animated.baseVal === alternate, `${property} preserved after rejection`);

                const owner = globalThis[interfaceName].prototype;
                const descriptor = Object.getOwnPropertyDescriptor(owner, property);
                assert(typeof descriptor.get === "function", `${interfaceName}.${property} getter`);
                assert(descriptor.enumerable && descriptor.configurable,
                  `${interfaceName}.${property} flags`);
              }
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated enumeration probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_transform_indices_reflect_replacement_and_bounds() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-transform-indices-reflect-replacement-and-bounds.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const ns = 'http://www.w3.org/2000/svg';
          const svg = document.createElementNS(ns, 'svg');
          const g = document.createElementNS(ns, 'g');
          g.setAttribute('transform', 'translate(5 6) scale(2 3)');
          const list = g.transform.baseVal;
          const previous = list[0];
          if (previous.matrix.e !== 5 || list[2] !== undefined || 2 in list ||
              Object.keys(list).filter(key => /^\d+$/.test(key)).join(',') !== '0,1') return false;
          const desc = Object.getOwnPropertyDescriptor(list, '0');
          if (!desc.enumerable || !desc.writable || desc.value.matrix.e !== 5 ||
              Reflect.deleteProperty(list, '0')) return false;
          const next = svg.createSVGTransform();
          next.setTranslate(1, 2);
          list[0] = next;
          if (list.getItem(0).matrix.e !== 1 || list.length !== 2) return false;
          const value = g.getAttribute('transform');
          previous.setScale(4, 4);
          if (value !== g.getAttribute('transform')) return false;
          for (const [write, error] of [
            [() => list[2] = next, 'IndexSizeError'],
            [() => list[0] = null, 'TypeError'],
            [() => g.transform.animVal[0] = next, 'NoModificationAllowedError']
          ]) {
            try { write(); return false; } catch (e) { if (e.name !== error) return false; }
          }
          list.removeItem(1);
          return !(1 in list) && list[1] === undefined;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_value_lists_convert_arguments_before_consulting_the_list() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-value-lists-convert-arguments-before-consulting-the-list.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const ns = "http://www.w3.org/2000/svg";
          const text = document.createElementNS(ns, "text");
          const polygon = document.createElementNS(ns, "polygon");
          function errorName(call) {
            try { call(); } catch (error) { return error.name; }
          }
          for (const name of ["x", "rotate", "points"]) {
            const shape = name === "points" ? polygon : text;
            const raw = name === "points" ? "10,0 20,0" : "10 20";
            const single = name === "points" ? "42,0" : "42";
            shape.setAttribute(name, raw);
            const base = shape === polygon ? polygon.points : text[name].baseVal;
            const anim = shape === polygon ? polygon.animatedPoints : text[name].animVal;
            const index = {valueOf() { throw new RangeError("conversion"); }};
            if (errorName(() => anim.initialize({})) !== "TypeError" ||
                errorName(() => anim.appendItem({})) !== "TypeError" ||
                errorName(() => anim.replaceItem({}, index)) !== "TypeError" ||
                errorName(() => anim.insertItemBefore(base[0], index)) !== "RangeError" ||
                errorName(() => anim.removeItem(index)) !== "RangeError" ||
                errorName(() => anim.removeItem(9)) !== "NoModificationAllowedError") return false;
            const item = base.getItem({valueOf() { shape.setAttribute(name, single); return 0; }});
            if ((shape === polygon ? item.x : item.value) !== 42) return false;
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn retained_svg_points_write_back_until_removed() {
    let mut vm = new_storage_html_test_vm("https://retained-svg-points.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const polygon = document.createElementNS("http://www.w3.org/2000/svg", "polygon");
          polygon.setAttribute("points", "1,2 3,4");
          const points = polygon.points;
          const old = points.getItem(0);
          polygon.setAttribute("points", "5,6 7,8");
          old.x = 22;
          const current = points.getItem(0);
          if (current !== old || current.x !== 22 || current.y !== 6 || points[1].x !== 7) return false;
          current.y = { valueOf() {
            polygon.setAttribute("points", "9,10");
            return 20;
          }};
          const next = points.getItem(0);
          if (current !== next || points.length !== 1 || next.x !== 9 || next.y !== 20) return false;
          next.x = 14;
          if (polygon.getAttribute("points").split(/[ ,]+/).join(",") !== "14,20") return false;
          polygon.removeAttribute("points");
          next.y = 42;
          return next.y === 42 && points.length === 0 && !polygon.hasAttribute("points");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_anchor_metadata_uses_dom_string_and_usv_string_reflection() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-anchor-metadata-uses-dom-string-and-usv-string-reflection.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const anchor = document.createElementNS('http://www.w3.org/2000/svg', 'a');
          for (const name of ['download', 'rel', 'hreflang', 'type']) {
            const descriptor = Object.getOwnPropertyDescriptor(SVGAElement.prototype, name);
            if (!descriptor || !descriptor.enumerable) return false;
            anchor[name] = '\ud83c\udf31MiXeD';
            if (anchor.getAttribute(name) !== '\ud83c\udf31MiXeD' || anchor[name] !== '\ud83c\udf31MiXeD') return false;
            anchor.removeAttribute(name);
            if (anchor[name] !== '') return false;
            let converted = false;
            try {
              descriptor.set.call({}, {toString() { converted = true; return 'bad'; }});
              return false;
            } catch (error) {
              if (!(error instanceof TypeError) || converted) return false;
            }
          }
          anchor.ping = '\ud800 /two';
          if (anchor.getAttribute('ping') !== '\ufffd /two' || anchor.ping !== '\ufffd /two') return false;
          anchor.referrerPolicy = 'ORIGIN';
          if (anchor.referrerPolicy !== 'origin' || anchor.getAttribute('referrerpolicy') !== 'ORIGIN') return false;
          anchor.referrerPolicy = 'unknown';
          return anchor.referrerPolicy === '';
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_animated_boolean_reflects_preserve_alpha() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-boolean.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const element = document.createElementNS(ns, "feConvolveMatrix");

              assert(typeof SVGAnimatedBoolean === "function", "animated boolean constructor");
              assert(typeof SVGFEConvolveMatrixElement === "function", "element constructor");
              assert(element instanceof SVGFEConvolveMatrixElement, "element interface");
              assert(Object.getPrototypeOf(SVGFEConvolveMatrixElement.prototype) === SVGElement.prototype,
                "element prototype parent");

              for (const constructor of [SVGAnimatedBoolean, SVGFEConvolveMatrixElement]) {
                let illegalConstructor = false;
                try {
                  new constructor();
                } catch (error) {
                  illegalConstructor = error instanceof TypeError;
                }
                assert(illegalConstructor, `${constructor.name} illegal constructor`);
              }

              const elementDescriptor = Object.getOwnPropertyDescriptor(
                SVGFEConvolveMatrixElement.prototype,
                "preserveAlpha",
              );
              assert(typeof elementDescriptor.get === "function", "preserveAlpha getter");
              assert(elementDescriptor.set === undefined, "preserveAlpha readonly");
              assert(elementDescriptor.enumerable && elementDescriptor.configurable,
                "preserveAlpha descriptor flags");

              const animated = element.preserveAlpha;
              assert(animated instanceof SVGAnimatedBoolean, "animated boolean interface");
              assert(Object.prototype.toString.call(animated) === "[object SVGAnimatedBoolean]",
                "animated boolean tag");
              assert(element.preserveAlpha === animated, "preserveAlpha SameObject");
              assert(!element.hasAttribute("preserveAlpha"), "getter does not create attribute");
              assert(animated.baseVal === false && animated.animVal === false, "initial value");

              const baseDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedBoolean.prototype,
                "baseVal",
              );
              const animDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedBoolean.prototype,
                "animVal",
              );
              assert(typeof baseDescriptor.get === "function" &&
                typeof baseDescriptor.set === "function", "baseVal descriptor");
              assert(typeof animDescriptor.get === "function" && animDescriptor.set === undefined,
                "animVal descriptor");
              assert(baseDescriptor.enumerable && baseDescriptor.configurable &&
                animDescriptor.enumerable && animDescriptor.configurable,
                "animated boolean descriptor flags");

              element.setAttribute("preserveAlpha", "true");
              assert(animated.baseVal === true && animated.animVal === true,
                "true content attribute");
              element.setAttribute("preserveAlpha", "false");
              assert(animated.baseVal === false && animated.animVal === false,
                "false content attribute");
              element.setAttribute("preserveAlpha", "TRUE");
              assert(animated.baseVal === false && animated.animVal === false,
                "invalid content attribute uses initial value");
              element.removeAttribute("preserveAlpha");
              assert(animated.baseVal === false && animated.animVal === false,
                "removed content attribute uses initial value");

              animated.baseVal = true;
              assert(element.getAttribute("preserveAlpha") === "true", "true reflection");
              assert(animated.baseVal === true && animated.animVal === true,
                "true reflected values");
              animated.baseVal = null;
              assert(element.getAttribute("preserveAlpha") === "false", "false reflection");
              assert(animated.baseVal === false && animated.animVal === false,
                "false reflected values");
              animated.baseVal = {};
              assert(element.getAttribute("preserveAlpha") === "true", "WebIDL ToBoolean");

              let incompatibleAnimatedReceiver = false;
              try {
                baseDescriptor.get.call({});
              } catch (error) {
                incompatibleAnimatedReceiver = error instanceof TypeError;
              }
              assert(incompatibleAnimatedReceiver, "animated boolean receiver brand");

              let incompatibleElementReceiver = false;
              try {
                elementDescriptor.get.call(document.createElementNS(ns, "rect"));
              } catch (error) {
                incompatibleElementReceiver = error instanceof TypeError;
              }
              assert(incompatibleElementReceiver, "element receiver brand");
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated boolean probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_string_lists_reflect_conditional_processing_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-string-list.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r##"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const text = document.createElementNS(ns, "text");

              assert(typeof SVGStringList === "function", "SVGStringList constructor");
              let illegalConstructor = false;
              try {
                new SVGStringList();
              } catch (error) {
                illegalConstructor = error instanceof TypeError;
              }
              assert(illegalConstructor, "SVGStringList illegal constructor");

              for (const name of ["requiredExtensions", "systemLanguage"]) {
                const descriptor = Object.getOwnPropertyDescriptor(
                  SVGGraphicsElement.prototype,
                  name,
                );
                assert(typeof descriptor.get === "function" && descriptor.set === undefined,
                  `${name} readonly descriptor`);
                assert(descriptor.enumerable && descriptor.configurable, `${name} flags`);
              }
              for (const name of ["length", "numberOfItems"]) {
                const descriptor = Object.getOwnPropertyDescriptor(SVGStringList.prototype, name);
                assert(typeof descriptor.get === "function" && descriptor.set === undefined,
                  `${name} descriptor`);
                assert(descriptor.enumerable && descriptor.configurable, `${name} flags`);
              }
              const methodLengths = {
                clear: 0,
                initialize: 1,
                getItem: 1,
                insertItemBefore: 2,
                replaceItem: 2,
                removeItem: 1,
                appendItem: 1,
              };
              for (const [name, length] of Object.entries(methodLengths)) {
                const descriptor = Object.getOwnPropertyDescriptor(SVGStringList.prototype, name);
                assert(typeof descriptor.value === "function", `${name} method`);
                assert(descriptor.value.length === length, `${name} arity`);
                assert(descriptor.enumerable && descriptor.configurable && descriptor.writable,
                  `${name} flags`);
              }

              const languages = text.systemLanguage;
              assert(languages instanceof SVGStringList, "systemLanguage interface");
              assert(Object.prototype.toString.call(languages) === "[object SVGStringList]",
                "SVGStringList tag");
              assert(text.systemLanguage === languages, "systemLanguage SameObject");
              assert(languages.length === 0 && languages.numberOfItems === 0,
                "absent attribute empty list");
              assert(!text.hasAttribute("systemLanguage"), "getter does not create attribute");

              const parsingCases = [
                ["en,fr,de", ["en", "fr", "de"]],
                ["en, fr, de", ["en", "fr", "de"]],
                ["en ,fr ,de", ["en", "fr", "de"]],
                ["en , fr , de", ["en", "fr", "de"]],
                ["  en, fr  ", ["en", "fr"]],
                [" \t\nen, fr\t\n ", ["en", "fr"]],
                ["en", ["en"]],
                ["en-US, zh-Hans, pt-BR", ["en-US", "zh-Hans", "pt-BR"]],
                ["en,,fr", ["en", "", "fr"]],
                ["", [""]],
                [",", ["", ""]],
                ["123, 456", ["123", "456"]],
                ["not-a-lang, ???, @#$", ["not-a-lang", "???", "@#$"]],
              ];
              for (const [raw, expected] of parsingCases) {
                text.setAttribute("systemLanguage", raw);
                assert(text.systemLanguage === languages, `SameObject after ${raw}`);
                assert(languages.length === expected.length, `length for ${raw}`);
                assert(languages.numberOfItems === expected.length,
                  `numberOfItems for ${raw}`);
                assert(Object.keys(languages).join() === expected.map((_, index) => index).join(),
                  `supported indices for ${raw}`);
                for (let index = 0; index < expected.length; index++) {
                  assert(languages.getItem(index) === expected[index],
                    `getItem ${index} for ${raw}`);
                  assert(languages[index] === expected[index], `index ${index} for ${raw}`);
                }
              }

              text.removeAttribute("systemLanguage");
              assert(languages.length === 0, "removed attribute empty list");
              const extensions = text.requiredExtensions;
              assert(text.requiredExtensions === extensions, "requiredExtensions SameObject");
              text.setAttribute("requiredExtensions", "  one\t two\nthree  ");
              assert(extensions.length === 3 && extensions[0] === "one" &&
                extensions[1] === "two" && extensions[2] === "three",
                "requiredExtensions space-separated parsing");

              assert(languages.initialize("en") === "en", "initialize return");
              assert(text.getAttribute("systemLanguage") === "en", "initialize reflection");
              assert(languages.appendItem("fr") === "fr", "append return");
              assert(text.getAttribute("systemLanguage") === "en,fr", "append reflection");
              assert(languages.insertItemBefore("de", 1) === "de", "insert return");
              assert(text.getAttribute("systemLanguage") === "en,de,fr", "insert reflection");
              assert(languages.insertItemBefore("it", 99) === "it", "clamped insert return");
              assert(text.getAttribute("systemLanguage") === "en,de,fr,it",
                "clamped insert reflection");
              assert(languages.replaceItem("zh", 1) === "zh", "replace return");
              assert(text.getAttribute("systemLanguage") === "en,zh,fr,it",
                "replace reflection");
              languages[2] = "pt-BR";
              assert(text.getAttribute("systemLanguage") === "en,zh,pt-BR,it",
                "indexed setter reflection");
              Object.defineProperty(languages, "0", {value: "es"});
              assert(text.getAttribute("systemLanguage") === "es,zh,pt-BR,it",
                "indexed definer reflection");
              const indexDescriptor = Object.getOwnPropertyDescriptor(languages, "0");
              assert(indexDescriptor.value === "es" && indexDescriptor.writable &&
                indexDescriptor.enumerable && indexDescriptor.configurable,
                "indexed property descriptor");
              assert(delete languages[0] === false, "supported index cannot be deleted");
              assert(languages.removeItem(1) === "zh", "remove return");
              assert(text.getAttribute("systemLanguage") === "es,pt-BR,it",
                "remove reflection");
              languages.clear();
              assert(text.getAttribute("systemLanguage") === "" && languages.length === 0,
                "clear reflection");

              extensions.initialize("alpha");
              extensions.appendItem("beta");
              assert(text.getAttribute("requiredExtensions") === "alpha beta",
                "requiredExtensions space serialization");
              assert(extensions.appendItem(null) === "null", "DOMString conversion");
              assert(text.getAttribute("requiredExtensions") === "alpha beta null",
                "converted string reflection");

              text.setAttribute("systemLanguage", "en,fr");
              for (const operation of [
                () => languages.getItem(9),
                () => languages.replaceItem("x", 9),
                () => languages.removeItem(9),
                () => { languages[9] = "x"; },
              ]) {
                let indexError = false;
                try {
                  operation();
                } catch (error) {
                  indexError = error instanceof DOMException && error.name === "IndexSizeError";
                }
                assert(indexError, "out-of-range operation");
              }

              let incompatibleListReceiver = false;
              try {
                SVGStringList.prototype.getItem.call({}, 0);
              } catch (error) {
                incompatibleListReceiver = error instanceof TypeError;
              }
              assert(incompatibleListReceiver, "SVGStringList receiver brand");

              const systemLanguageGetter = Object.getOwnPropertyDescriptor(
                SVGGraphicsElement.prototype,
                "systemLanguage",
              ).get;
              let incompatibleElementReceiver = false;
              try {
                systemLanguageGetter.call(document.createElementNS(ns, "filter"));
              } catch (error) {
                incompatibleElementReceiver = error instanceof TypeError;
              }
              assert(incompatibleElementReceiver, "SVGGraphicsElement receiver brand");
              return "ok";
            })()
            "##,
        )
        .expect("SVG string list probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn registered_svg_angle_wrappers_retain_the_marker_and_its_units() {
    let mut vm = new_storage_html_test_vm(
        "https://registered-svg-angle-wrappers-retain-the-marker-and-its-units.test/",
    );
    vm.eval(
        r#"
globalThis.marker = document.createElementNS("http://www.w3.org/2000/svg", "marker");
marker.setAttribute("orient", "45deg");
globalThis.nativeItem = marker.orientAngle.baseVal;
"#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "nativeItem").into())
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
    let result = vm
        .eval(
            r#"
        (() => {
          if (wrapped.value !== 45 || wrapped.valueAsString !== "45deg") return false;
          wrapped.valueInSpecifiedUnits = 90;
          if (nativeItem.value !== 90 || marker.getAttribute("orient") !== "90deg") return false;
          wrapped.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_DEG, 180);
          wrapped.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD);
          if (nativeItem.unitType !== SVGAngle.SVG_ANGLETYPE_RAD ||
              Math.abs(nativeItem.valueInSpecifiedUnits - Math.PI) > 0.00001) return false;
          marker.setAttribute("orient", "30deg");
          if (wrapped.value !== 30) return false;
          const copy = document.createElementNS("http://www.w3.org/2000/svg", "marker");
          copy.setOrientToAngle(wrapped);
          return copy.orientAngle.baseVal.value === 30 && marker.orientAngle.baseVal === nativeItem;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_angle_conversions_preserve_finite_float_values_and_round_trip() {
    let mut vm = new_storage_html_test_vm("https://svg-angle-conversions.test/");
    let result = vm
        .eval(
            r#"
            (() => {
              const ns = "http://www.w3.org/2000/svg";
              const svg = document.createElementNS(ns, "svg");
              const angle = svg.createSVGAngle();
              const copy = svg.createSVGAngle();
              const limit = Math.fround(3.4028234663852886e38);
              const check = (condition, label) => {
                if (!condition) throw new Error(label);
              };
              function roundTrip(source, value, unit) {
                check(source.valueInSpecifiedUnits === value, "specified " + source.valueAsString);
                check(source.unitType === unit, "unit");
                check(Number.isFinite(source.value), "degree overflow");
                copy.valueAsString = source.valueAsString;
                check(copy.unitType === unit && copy.valueInSpecifiedUnits === value, "parse");
                check(copy.valueAsString === source.valueAsString, "serialize");
              }

              angle.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD, -0);
              check(angle.valueAsString === "0rad", "negative zero");
              angle.valueAsString = "-0grad";
              check(angle.valueAsString === "0grad", "parsed zero");
              angle.value = 3.4e38;
              roundTrip(angle, limit, SVGAngle.SVG_ANGLETYPE_GRAD);

              for (const sign of [-1, 1]) {
                angle.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD, sign * 1e38);
                check(angle.value === sign * limit, "clamped degrees");
                roundTrip(angle, Math.fround(sign * 1e38), SVGAngle.SVG_ANGLETYPE_RAD);
                angle.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_DEG);
                roundTrip(angle, sign * limit, SVGAngle.SVG_ANGLETYPE_DEG);
              }

              const marker = document.createElementNS(ns, "marker");
              marker.setAttribute("orient", "1e38turn");
              const live = marker.orientAngle.baseVal;
              check(live.value === limit, "clamped marker");
              live.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD);
              roundTrip(live, limit, SVGAngle.SVG_ANGLETYPE_RAD);
              check(marker.getAttribute("orient") === live.valueAsString, "reflected conversion");
              live.valueInSpecifiedUnits = -0;
              check(marker.getAttribute("orient") === "0rad", "reflected zero");

              for (const set of [
                () => { angle.value = 1e39; },
                () => { angle.valueInSpecifiedUnits = 1e39; },
                () => angle.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD, 1e39),
              ]) {
                const before = angle.valueAsString;
                let rejected = false;
                try { set(); } catch (error) { rejected = error instanceof TypeError; }
                check(rejected && before === angle.valueAsString, "invalid float input");
              }
              return "ok";
            })()
            "#,
        )
        .expect("SVG angle conversion should stay within the WebIDL float range");
    assert_eq!(result, "ok");
}

#[test]
fn svg_marker_orient_angle_is_a_live_animated_angle() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-angle.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const close = (actual, expected) => Math.abs(actual - expected) < 1e-9;
              const ns = "http://www.w3.org/2000/svg";
              const marker = document.createElementNS(ns, "marker");

              for (const constructor of [SVGMarkerElement, SVGAnimatedAngle, SVGAngle]) {
                assert(typeof constructor === "function", `${constructor.name} constructor`);
                let illegalConstructor = false;
                try {
                  new constructor();
                } catch (error) {
                  illegalConstructor = error instanceof TypeError;
                }
                assert(illegalConstructor, `${constructor.name} illegal constructor`);
              }
              assert(marker instanceof SVGMarkerElement, "marker interface");
              assert(Object.getPrototypeOf(SVGMarkerElement.prototype) === SVGElement.prototype,
                "marker prototype parent");

              const markerDescriptor = Object.getOwnPropertyDescriptor(
                SVGMarkerElement.prototype,
                "orientAngle",
              );
              assert(typeof markerDescriptor.get === "function" &&
                markerDescriptor.set === undefined, "orientAngle readonly descriptor");
              assert(markerDescriptor.enumerable && markerDescriptor.configurable,
                "orientAngle descriptor flags");

              const animated = marker.orientAngle;
              const base = animated.baseVal;
              const anim = animated.animVal;
              assert(animated instanceof SVGAnimatedAngle, "animated angle interface");
              assert(base instanceof SVGAngle && anim instanceof SVGAngle, "angle interfaces");
              assert(base !== anim, "base and animated values are distinct");
              assert(marker.orientAngle === animated, "orientAngle SameObject");
              assert(base.value === 0 && anim.value === 0, "initial values");
              assert(base.unitType === SVGAngle.SVG_ANGLETYPE_UNSPECIFIED, "initial unit");
              assert(!marker.hasAttribute("orient"), "getter does not create attribute");
              assert(marker.orientType instanceof SVGAnimatedEnumeration, "orientType interface");
              assert(marker.orientType.baseVal === SVGMarkerElement.SVG_MARKER_ORIENT_ANGLE,
                "initial orientType");
              assert(marker.markerUnits instanceof SVGAnimatedEnumeration,
                "markerUnits interface");
              assert(marker.markerUnits.baseVal ===
                SVGMarkerElement.SVG_MARKERUNITS_STROKEWIDTH, "initial markerUnits");
              marker.markerUnits.baseVal = SVGMarkerElement.SVG_MARKERUNITS_USERSPACEONUSE;
              assert(marker.getAttribute("markerUnits") === "userSpaceOnUse",
                "markerUnits reflection");

              base.value = 100;
              assert(base.value === 100 && marker.orientAngle.baseVal.value === 100,
                "cached base value is live");
              assert(marker.getAttribute("orient") === "100", "value reflects to orient");
              marker.orientAngle.baseVal = -1;
              assert(marker.orientAngle.baseVal === base && base.value === 100,
                "baseVal assignment is ignored");

              marker.setAttribute("orient", "1.5707963267948966rad");
              assert(close(base.value, 90), "content attribute converts to degrees");
              assert(base.unitType === SVGAngle.SVG_ANGLETYPE_RAD, "content attribute unit");
              assert(base.valueInSpecifiedUnits === Math.fround(Math.PI / 2), "specified float");
              assert(anim.unitType === SVGAngle.SVG_ANGLETYPE_RAD && close(anim.value, 90),
                "animVal tracks content attribute");
              assert(marker.orientType.baseVal === SVGMarkerElement.SVG_MARKER_ORIENT_ANGLE,
                "angle orientType");

              marker.setOrientToAuto();
              assert(marker.getAttribute("orient") === "auto", "setOrientToAuto reflection");
              assert(marker.orientType.baseVal === SVGMarkerElement.SVG_MARKER_ORIENT_AUTO,
                "automatic orientType");
              assert(base.value === 0 && base.unitType === SVGAngle.SVG_ANGLETYPE_UNSPECIFIED,
                "automatic orient angle");

              marker.setAttribute("orient", "400grad");
              assert(base.value === 360 && base.unitType === SVGAngle.SVG_ANGLETYPE_GRAD,
                "grad content attribute");

              const svg = document.createElementNS(ns, "svg");
              const standalone = svg.createSVGAngle();
              assert(standalone instanceof SVGAngle, "createSVGAngle result");
              standalone.newValueSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_RAD, Math.PI);
              assert(close(standalone.value, 180), "newValueSpecifiedUnits conversion");
              standalone.convertToSpecifiedUnits(SVGAngle.SVG_ANGLETYPE_GRAD);
              assert(close(standalone.valueInSpecifiedUnits, 200), "unit conversion");
              assert(standalone.valueAsString === "200grad", "unit serialization");
              marker.setOrientToAngle(standalone);
              assert(marker.getAttribute("orient") === "200grad", "setOrientToAngle reflection");
              assert(marker.orientAngle.baseVal.value === 180, "setOrientToAngle value");

              let readonlyAnim = false;
              try {
                anim.value = 1;
              } catch (error) {
                readonlyAnim = error.name === "NoModificationAllowedError";
              }
              assert(readonlyAnim, "animVal is read-only");

              let incompatibleReceiver = false;
              try {
                markerDescriptor.get.call(document.createElementNS(ns, "rect"));
              } catch (error) {
                incompatibleReceiver = error instanceof TypeError;
              }
              assert(incompatibleReceiver, "marker receiver brand");
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated angle probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_filter_and_text_path_enumerations_reflect_typed_content_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-filter-enumerations.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const interfaceCases = [
                ["feBlend", SVGFEBlendElement, SVGElement],
                ["feColorMatrix", SVGFEColorMatrixElement, SVGElement],
                ["feComposite", SVGFECompositeElement, SVGElement],
                ["feConvolveMatrix", SVGFEConvolveMatrixElement, SVGElement],
                ["feDisplacementMap", SVGFEDisplacementMapElement, SVGElement],
                ["feMorphology", SVGFEMorphologyElement, SVGElement],
                ["feTurbulence", SVGFETurbulenceElement, SVGElement],
                ["feFuncA", SVGFEFuncAElement, SVGComponentTransferFunctionElement],
                ["feFuncB", SVGFEFuncBElement, SVGComponentTransferFunctionElement],
                ["feFuncG", SVGFEFuncGElement, SVGComponentTransferFunctionElement],
                ["feFuncR", SVGFEFuncRElement, SVGComponentTransferFunctionElement],
                ["textPath", SVGTextPathElement, SVGTextContentElement],
              ];

              for (const [tag, constructor, parent] of interfaceCases) {
                const element = document.createElementNS(ns, tag);
                assert(element instanceof constructor, `${tag} interface`);
                assert(Object.getPrototypeOf(constructor.prototype) === parent.prototype,
                  `${constructor.name} parent`);
                let illegalConstructor = false;
                try {
                  new constructor();
                } catch (error) {
                  illegalConstructor = error instanceof TypeError;
                }
                assert(illegalConstructor, `${constructor.name} illegal constructor`);
              }

              const constantGroups = [
                [SVGComponentTransferFunctionElement, [
                  ["SVG_FECOMPONENTTRANSFER_TYPE_UNKNOWN", 0],
                  ["SVG_FECOMPONENTTRANSFER_TYPE_IDENTITY", 1],
                  ["SVG_FECOMPONENTTRANSFER_TYPE_TABLE", 2],
                  ["SVG_FECOMPONENTTRANSFER_TYPE_DISCRETE", 3],
                  ["SVG_FECOMPONENTTRANSFER_TYPE_LINEAR", 4],
                  ["SVG_FECOMPONENTTRANSFER_TYPE_GAMMA", 5],
                ]],
                [SVGFEBlendElement, [
                  ["SVG_FEBLEND_MODE_UNKNOWN", 0],
                  ["SVG_FEBLEND_MODE_NORMAL", 1],
                  ["SVG_FEBLEND_MODE_MULTIPLY", 2],
                  ["SVG_FEBLEND_MODE_SCREEN", 3],
                  ["SVG_FEBLEND_MODE_DARKEN", 4],
                  ["SVG_FEBLEND_MODE_LIGHTEN", 5],
                  ["SVG_FEBLEND_MODE_OVERLAY", 6],
                  ["SVG_FEBLEND_MODE_COLOR_DODGE", 7],
                  ["SVG_FEBLEND_MODE_COLOR_BURN", 8],
                  ["SVG_FEBLEND_MODE_HARD_LIGHT", 9],
                  ["SVG_FEBLEND_MODE_SOFT_LIGHT", 10],
                  ["SVG_FEBLEND_MODE_DIFFERENCE", 11],
                  ["SVG_FEBLEND_MODE_EXCLUSION", 12],
                  ["SVG_FEBLEND_MODE_HUE", 13],
                  ["SVG_FEBLEND_MODE_SATURATION", 14],
                  ["SVG_FEBLEND_MODE_COLOR", 15],
                  ["SVG_FEBLEND_MODE_LUMINOSITY", 16],
                ]],
                [SVGFEColorMatrixElement, [
                  ["SVG_FECOLORMATRIX_TYPE_UNKNOWN", 0],
                  ["SVG_FECOLORMATRIX_TYPE_MATRIX", 1],
                  ["SVG_FECOLORMATRIX_TYPE_SATURATE", 2],
                  ["SVG_FECOLORMATRIX_TYPE_HUEROTATE", 3],
                  ["SVG_FECOLORMATRIX_TYPE_LUMINANCETOALPHA", 4],
                ]],
                [SVGFECompositeElement, [
                  ["SVG_FECOMPOSITE_OPERATOR_UNKNOWN", 0],
                  ["SVG_FECOMPOSITE_OPERATOR_OVER", 1],
                  ["SVG_FECOMPOSITE_OPERATOR_IN", 2],
                  ["SVG_FECOMPOSITE_OPERATOR_OUT", 3],
                  ["SVG_FECOMPOSITE_OPERATOR_ATOP", 4],
                  ["SVG_FECOMPOSITE_OPERATOR_XOR", 5],
                  ["SVG_FECOMPOSITE_OPERATOR_LIGHTER", 7],
                  ["SVG_FECOMPOSITE_OPERATOR_ARITHMETIC", 6],
                ]],
                [SVGFEConvolveMatrixElement, [
                  ["SVG_EDGEMODE_UNKNOWN", 0],
                  ["SVG_EDGEMODE_DUPLICATE", 1],
                  ["SVG_EDGEMODE_WRAP", 2],
                  ["SVG_EDGEMODE_NONE", 3],
                ]],
                [SVGFEDisplacementMapElement, [
                  ["SVG_CHANNEL_UNKNOWN", 0],
                  ["SVG_CHANNEL_R", 1],
                  ["SVG_CHANNEL_G", 2],
                  ["SVG_CHANNEL_B", 3],
                  ["SVG_CHANNEL_A", 4],
                ]],
                [SVGFEMorphologyElement, [
                  ["SVG_MORPHOLOGY_OPERATOR_UNKNOWN", 0],
                  ["SVG_MORPHOLOGY_OPERATOR_ERODE", 1],
                  ["SVG_MORPHOLOGY_OPERATOR_DILATE", 2],
                ]],
                [SVGFETurbulenceElement, [
                  ["SVG_TURBULENCE_TYPE_UNKNOWN", 0],
                  ["SVG_TURBULENCE_TYPE_FRACTALNOISE", 1],
                  ["SVG_TURBULENCE_TYPE_TURBULENCE", 2],
                  ["SVG_STITCHTYPE_UNKNOWN", 0],
                  ["SVG_STITCHTYPE_STITCH", 1],
                  ["SVG_STITCHTYPE_NOSTITCH", 2],
                ]],
                [SVGTextPathElement, [
                  ["TEXTPATH_METHODTYPE_UNKNOWN", 0],
                  ["TEXTPATH_METHODTYPE_ALIGN", 1],
                  ["TEXTPATH_METHODTYPE_STRETCH", 2],
                  ["TEXTPATH_SPACINGTYPE_UNKNOWN", 0],
                  ["TEXTPATH_SPACINGTYPE_AUTO", 1],
                  ["TEXTPATH_SPACINGTYPE_EXACT", 2],
                  ["TEXTPATH_SIDETYPE_UNKNOWN", 0],
                  ["TEXTPATH_SIDETYPE_LEFT", 1],
                  ["TEXTPATH_SIDETYPE_RIGHT", 2],
                ]],
              ];
              for (const [constructor, constants] of constantGroups) {
                for (const [name, expected] of constants) {
                  assert(constructor[name] === expected, `${constructor.name}.${name}`);
                  assert(constructor.prototype[name] === expected,
                    `${constructor.name}.prototype.${name}`);
                }
              }

              const blend = document.createElementNS(ns, "feBlend");
              const blendModes = [
                ["normal", 1], ["multiply", 2], ["screen", 3], ["darken", 4],
                ["lighten", 5], ["overlay", 6], ["color-dodge", 7], ["color-burn", 8],
                ["hard-light", 9], ["soft-light", 10], ["difference", 11],
                ["exclusion", 12], ["hue", 13], ["saturation", 14], ["color", 15],
                ["luminosity", 16],
              ];
              for (const [keyword, value] of blendModes) {
                blend.setAttribute("mode", keyword);
                assert(blend.mode.baseVal === value, `feBlend parses ${keyword}`);
                blend.mode.baseVal = value;
                assert(blend.getAttribute("mode") === keyword, `feBlend serializes ${keyword}`);
              }

              const cases = [
                ["feFuncR", SVGComponentTransferFunctionElement, "type", 1, 5, "gamma", 6],
                ["feBlend", SVGFEBlendElement, "mode", 1, 16, "luminosity", 17],
                ["feColorMatrix", SVGFEColorMatrixElement, "type", 1, 4, "luminanceToAlpha", 5],
                ["feComposite", SVGFECompositeElement, "operator", 1, 6, "arithmetic", 8],
                ["feConvolveMatrix", SVGFEConvolveMatrixElement, "edgeMode", 1, 3, "none", 4],
                ["feDisplacementMap", SVGFEDisplacementMapElement, "xChannelSelector", 4, 1, "R", 5],
                ["feDisplacementMap", SVGFEDisplacementMapElement, "yChannelSelector", 4, 3, "B", 5],
                ["feMorphology", SVGFEMorphologyElement, "operator", 1, 2, "dilate", 3],
                ["feTurbulence", SVGFETurbulenceElement, "stitchTiles", 2, 1, "stitch", 3],
                ["feTurbulence", SVGFETurbulenceElement, "type", 2, 1, "fractalNoise", 3],
                ["textPath", SVGTextPathElement, "method", 1, 2, "stretch", 3],
                ["textPath", SVGTextPathElement, "spacing", 2, 1, "auto", 3],
                ["textPath", SVGTextPathElement, "side", 1, 2, "right", 3],
              ];

              for (const [tag, owner, property, initial, alternate, serialized, invalid] of cases) {
                const element = document.createElementNS(ns, tag);
                const animated = element[property];
                assert(animated instanceof SVGAnimatedEnumeration, `${tag}.${property} interface`);
                assert(element[property] === animated, `${tag}.${property} SameObject`);
                assert(animated.baseVal === initial && animated.animVal === initial,
                  `${tag}.${property} initial value`);

                element.setAttribute(property, serialized);
                assert(animated.baseVal === alternate && animated.animVal === alternate,
                  `${tag}.${property} content attribute update`);
                element.setAttribute(property, "invalid");
                assert(animated.baseVal === initial, `${tag}.${property} invalid content attribute`);
                element.removeAttribute(property);
                assert(animated.baseVal === initial, `${tag}.${property} removed content attribute`);

                animated.baseVal = alternate;
                assert(element.getAttribute(property) === serialized,
                  `${tag}.${property} reflected value`);
                let rejected = false;
                try {
                  animated.baseVal = invalid;
                } catch (error) {
                  rejected = error instanceof TypeError;
                }
                assert(rejected, `${tag}.${property} invalid IDL value`);
                assert(animated.baseVal === alternate,
                  `${tag}.${property} preserved after rejection`);

                const descriptor = Object.getOwnPropertyDescriptor(owner.prototype, property);
                assert(typeof descriptor.get === "function", `${owner.name}.${property} getter`);
                assert(descriptor.enumerable && descriptor.configurable,
                  `${owner.name}.${property} flags`);
              }
              return "ok";
            })()
            "#,
        )
        .expect("SVG filter enumeration probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_animated_integers_reflect_filter_content_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-integer.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const convolve = document.createElementNS(ns, "feConvolveMatrix");
              const turbulence = document.createElementNS(ns, "feTurbulence");

              assert(typeof SVGAnimatedInteger === "function", "constructor exposed");
              let illegalConstructor = false;
              try {
                new SVGAnimatedInteger();
              } catch (error) {
                illegalConstructor = error instanceof TypeError;
              }
              assert(illegalConstructor, "illegal constructor");

              const baseDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedInteger.prototype,
                "baseVal",
              );
              const animDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedInteger.prototype,
                "animVal",
              );
              assert(typeof baseDescriptor.get === "function" &&
                typeof baseDescriptor.set === "function", "baseVal descriptor");
              assert(typeof animDescriptor.get === "function" && animDescriptor.set === undefined,
                "animVal descriptor");
              assert(baseDescriptor.enumerable && baseDescriptor.configurable &&
                animDescriptor.enumerable && animDescriptor.configurable,
                "animated integer descriptor flags");

              const orderX = convolve.orderX;
              const orderY = convolve.orderY;
              const targetX = convolve.targetX;
              const targetY = convolve.targetY;
              const numOctaves = turbulence.numOctaves;
              for (const [owner, property, value, initial] of [
                [convolve, "orderX", orderX, 3],
                [convolve, "orderY", orderY, 3],
                [convolve, "targetX", targetX, 0],
                [convolve, "targetY", targetY, 0],
                [turbulence, "numOctaves", numOctaves, 1],
              ]) {
                assert(value instanceof SVGAnimatedInteger, `${property} interface`);
                assert(Object.prototype.toString.call(value) === "[object SVGAnimatedInteger]",
                  `${property} tag`);
                assert(owner[property] === value, `${property} SameObject`);
                assert(value.baseVal === initial && value.animVal === initial,
                  `${property} initial value`);
                const descriptor = Object.getOwnPropertyDescriptor(
                  Object.getPrototypeOf(owner),
                  property,
                );
                assert(typeof descriptor.get === "function" && descriptor.set === undefined,
                  `${property} element descriptor`);
                assert(descriptor.enumerable && descriptor.configurable,
                  `${property} element descriptor flags`);
              }

              convolve.setAttribute("order", "5");
              assert(orderX.baseVal === 5 && orderY.baseVal === 5, "single order value");
              convolve.setAttribute("order", "5 7");
              assert(orderX.baseVal === 5 && orderY.baseVal === 7, "paired order values");
              convolve.setAttribute("order", "5, 7");
              assert(orderX.baseVal === 5 && orderY.baseVal === 7, "comma order values");
              convolve.setAttribute("order", "-1.5");
              assert(orderX.baseVal === 3 && orderY.baseVal === 3, "invalid order value");
              convolve.removeAttribute("order");
              assert(orderX.baseVal === 3 && orderY.baseVal === 3, "removed order value");

              convolve.setAttribute("targetX", "42");
              convolve.setAttribute("targetY", "-4");
              turbulence.setAttribute("numOctaves", "6");
              assert(targetX.baseVal === 42 && targetY.baseVal === -4,
                "target content attributes");
              assert(numOctaves.baseVal === 6, "numOctaves content attribute");
              turbulence.setAttribute("numOctaves", "invalid");
              assert(numOctaves.baseVal === 1, "invalid numOctaves value");

              targetX.baseVal = -1;
              assert(convolve.getAttribute("targetX") === "-1", "negative reflection");
              assert(targetX.baseVal === -1 && targetX.animVal === -1,
                "negative reflected values");
              targetX.baseVal = 300;
              assert(targetX.baseVal === 300, "positive assignment");
              targetX.baseVal = "aString";
              assert(targetX.baseVal === 0 && convolve.getAttribute("targetX") === "0",
                "WebIDL string conversion");
              targetX.baseVal = convolve;
              assert(targetX.baseVal === 0, "WebIDL object conversion");

              orderX.baseVal = -2;
              assert(orderX.baseVal === -2 && orderY.baseVal === 3,
                "orderX reflected independently");
              assert(convolve.getAttribute("order") === "-2 3", "orderX serialization");
              orderY.baseVal = 8;
              assert(orderX.baseVal === -2 && orderY.baseVal === 8,
                "orderY reflected independently");
              assert(convolve.getAttribute("order") === "-2 8", "orderY serialization");

              let incompatibleAnimatedReceiver = false;
              try {
                baseDescriptor.get.call({});
              } catch (error) {
                incompatibleAnimatedReceiver = error instanceof TypeError;
              }
              assert(incompatibleAnimatedReceiver, "animated integer receiver brand");

              const orderDescriptor = Object.getOwnPropertyDescriptor(
                SVGFEConvolveMatrixElement.prototype,
                "orderX",
              );
              let incompatibleElementReceiver = false;
              try {
                orderDescriptor.get.call(turbulence);
              } catch (error) {
                incompatibleElementReceiver = error instanceof TypeError;
              }
              assert(incompatibleElementReceiver, "element receiver brand");
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated integer probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_svg_element_value_factories_create_typed_objects() {
    let mut vm = new_parsed_test_vm(
        "https://svg-value-factories.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const rejectsTypeError = callback => {
                try {
                  callback();
                  return false;
                } catch (error) {
                  return error instanceof TypeError;
                }
              };
              const rejectsDom = (name, callback) => {
                try {
                  callback();
                  return false;
                } catch (error) {
                  return error.name === name;
                }
              };
              const ns = "http://www.w3.org/2000/svg";
              const svg = document.createElementNS(ns, "svg");
              const wrongReceiver = document.createElementNS(ns, "rect");

              const factoryNames = [
                "createSVGNumber",
                "createSVGLength",
                "createSVGAngle",
                "createSVGPoint",
                "createSVGMatrix",
                "createSVGRect",
                "createSVGTransform",
                "createSVGTransformFromMatrix",
              ];
              for (const name of factoryNames) {
                const descriptor = Object.getOwnPropertyDescriptor(SVGSVGElement.prototype, name);
                assert(typeof descriptor.value === "function", `${name} method`);
                assert(descriptor.value.length === 0, `${name} arity`);
                assert(descriptor.enumerable && descriptor.configurable && descriptor.writable,
                  `${name} descriptor flags`);
                assert(rejectsTypeError(() => descriptor.value.call(wrongReceiver)),
                  `${name} receiver brand`);
              }

              const number = svg.createSVGNumber();
              const length = svg.createSVGLength();
              const point = svg.createSVGPoint();
              const rect = svg.createSVGRect();
              assert(number instanceof SVGNumber && number.value === 0, "SVGNumber result");
              assert(length instanceof SVGLength && length.value === 0 &&
                length.unitType === SVGLength.SVG_LENGTHTYPE_NUMBER, "SVGLength result");
              assert(point instanceof DOMPoint && point instanceof SVGPoint,
                "SVGPoint result interface");
              assert(point.x === 0 && point.y === 0 && point.z === 0 && point.w === 1,
                "SVGPoint defaults");
              assert(rect instanceof SVGRect && !(rect instanceof DOMRect),
                "SVGRect result interface");
              assert(rect.x === 0 && rect.y === 0 && rect.width === 0 && rect.height === 0,
                "SVGRect defaults");
              assert(svg.createSVGNumber() !== number && svg.createSVGLength() !== length &&
                svg.createSVGPoint() !== point && svg.createSVGRect() !== rect,
                "factories return new objects");

              number.value = 2;
              assert(number.value === 2, "SVGNumber assignment");
              assert(rejectsTypeError(() => { number.value = NaN; }),
                "SVGNumber rejects NaN");
              assert(number.value === 2, "SVGNumber preserves rejected assignment");

              length.valueAsString = "2px";
              assert(length.value === 2 && length.valueAsString === "2px",
                "SVGLength assignment");
              assert(rejectsDom("NotSupportedError", () => {
                length.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_UNKNOWN);
              }), "SVGLength rejects unsupported unit");
              assert(rejectsDom("SyntaxError", () => { length.valueAsString = "10deg"; }),
                "SVGLength rejects invalid syntax");
              assert(rejectsTypeError(() => { length.value = NaN; }),
                "SVGLength rejects NaN");
              assert(length.value === 2 && length.valueAsString === "2px",
                "SVGLength preserves rejected assignments");

              point.x = 100;
              point.y = 200;
              assert(point.x === 100 && point.y === 200, "SVGPoint assignment");
              for (const invalid of [point, NaN, Infinity]) {
                assert(rejectsTypeError(() => { point.x = invalid; }),
                  "SVGPoint rejects non-finite values");
                assert(point.x === 100, "SVGPoint preserves rejected assignment");
              }
              point.y = null;
              assert(point.y === 0, "SVGPoint converts null");

              Object.assign(rect, { x: 100, y: 200, width: 300, height: 400 });
              assert(rect.x === 100 && rect.y === 200 && rect.width === 300 &&
                rect.height === 400, "SVGRect assignment");
              for (const [property, invalid] of [
                ["x", rect],
                ["y", "aString"],
                ["width", svg],
                ["height", NaN],
              ]) {
                assert(rejectsTypeError(() => { rect[property] = invalid; }),
                  `SVGRect rejects invalid ${property}`);
              }
              rect.y = null;
              assert(rect.y === 0, "SVGRect converts null");

              const regularPoint = new DOMPoint();
              const regularRect = new DOMRect();
              regularPoint.x = NaN;
              regularRect.x = Infinity;
              assert(Number.isNaN(regularPoint.x) && regularRect.x === Infinity,
                "regular geometry objects remain unrestricted");
              return "ok";
            })()
            "#,
        )
        .expect("SVG value factory probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_fit_to_view_box_attributes_are_live_and_reflected() {
    let mut vm = new_parsed_test_vm(
        "https://svg-fit-to-view-box.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const throws = (callback, expected, message) => {
                try {
                  callback();
                } catch (error) {
                  assert(error.name === expected, `${message}: ${error.name}`);
                  return;
                }
                throw new Error(`${message}: did not throw`);
              };
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(typeof descriptor?.get === "function", `${prototype.constructor.name}.${name} getter`);
                assert(descriptor.set === undefined, `${prototype.constructor.name}.${name} setter`);
                assert(descriptor.enumerable && descriptor.configurable,
                  `${prototype.constructor.name}.${name} flags`);
                return descriptor;
              };
              const ns = "http://www.w3.org/2000/svg";

              for (const constructor of [
                SVGAnimatedRect,
                SVGPreserveAspectRatio,
                SVGAnimatedPreserveAspectRatio,
              ]) {
                assert(typeof constructor === "function", `${constructor.name} constructor`);
                throws(() => new constructor(), "TypeError", `${constructor.name} illegal constructor`);
              }

              const fitCases = [
                ["svg", SVGSVGElement],
                ["symbol", SVGSymbolElement],
                ["marker", SVGMarkerElement],
                ["pattern", SVGPatternElement],
                ["view", SVGViewElement],
              ];
              for (const [localName, constructor] of fitCases) {
                accessor(constructor.prototype, "viewBox");
                accessor(constructor.prototype, "preserveAspectRatio");
                const element = document.createElementNS(ns, localName);
                const viewBox = element.viewBox;
                const aspectRatio = element.preserveAspectRatio;
                assert(viewBox instanceof SVGAnimatedRect, `${localName}.viewBox interface`);
                assert(aspectRatio instanceof SVGAnimatedPreserveAspectRatio,
                  `${localName}.preserveAspectRatio interface`);
                assert(element.viewBox === viewBox, `${localName}.viewBox SameObject`);
                assert(element.preserveAspectRatio === aspectRatio,
                  `${localName}.preserveAspectRatio SameObject`);
              }

              const imageDescriptor = accessor(
                SVGImageElement.prototype,
                "preserveAspectRatio",
              );
              assert(!("viewBox" in SVGImageElement.prototype), "image has no viewBox");
              const image = document.createElementNS(ns, "image");
              assert(image.preserveAspectRatio instanceof SVGAnimatedPreserveAspectRatio,
                "image preserveAspectRatio interface");
              assert(image.preserveAspectRatio === image.preserveAspectRatio,
                "image preserveAspectRatio SameObject");

              const svg = document.createElementNS(ns, "svg");
              const animatedRect = svg.viewBox;
              const baseRect = animatedRect.baseVal;
              const animRect = animatedRect.animVal;
              assert(baseRect instanceof SVGRect && animRect instanceof SVGRect,
                "viewBox rectangle interfaces");
              for (const rect of [baseRect, animRect]) {
                assert(!(rect instanceof DOMRect), "viewBox uses native SVGRect, not DOMRect");
                assert(Object.getPrototypeOf(rect) === SVGRect.prototype,
                  "viewBox native rectangle prototype");
                assert(Object.prototype.toString.call(rect) === "[object SVGRect]",
                  "viewBox native rectangle tag");
              }
              assert(baseRect !== animRect, "viewBox base and animated rectangles are distinct");
              assert(Object.prototype.toString.call(animatedRect) === "[object SVGAnimatedRect]",
                "animated rectangle tag");
              assert(baseRect.x === 0 && baseRect.y === 0 &&
                baseRect.width === 0 && baseRect.height === 0, "initial viewBox");
              assert(!svg.hasAttribute("viewBox"), "viewBox getter does not create attribute");

              svg.setAttribute("viewBox", "10 20 30 40");
              assert(baseRect.x === 10 && baseRect.y === 20 &&
                baseRect.width === 30 && baseRect.height === 40,
                "cached base rectangle tracks content attribute");
              assert(animRect.x === 10 && animRect.y === 20 &&
                animRect.width === 30 && animRect.height === 40,
                "cached animated rectangle tracks content attribute");
              baseRect.x = 11;
              assert(svg.getAttribute("viewBox") === "11 20 30 40",
                "base rectangle mutation reflects to viewBox");
              assert(baseRect.x === 11 && animRect.x === 11,
                "viewBox values remain synchronized after mutation");
              throws(() => { animRect.x = 12; }, "NoModificationAllowedError",
                "animated rectangle is read-only");
              svg.setAttribute("viewBox", "0 0 -1 2");
              assert(baseRect.x === 0 && baseRect.width === 0,
                "invalid viewBox uses the initial value");
              svg.removeAttribute("viewBox");
              assert(baseRect.x === 0 && baseRect.height === 0,
                "removed viewBox uses the initial value");

              const animatedAspectRatio = svg.preserveAspectRatio;
              const baseAspectRatio = animatedAspectRatio.baseVal;
              const animAspectRatio = animatedAspectRatio.animVal;
              assert(baseAspectRatio instanceof SVGPreserveAspectRatio &&
                animAspectRatio instanceof SVGPreserveAspectRatio,
                "preserveAspectRatio value interfaces");
              assert(baseAspectRatio !== animAspectRatio,
                "preserveAspectRatio base and animated values are distinct");
              assert(baseAspectRatio.align ===
                SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMIDYMID,
                "initial preserveAspectRatio align");
              assert(baseAspectRatio.meetOrSlice ===
                SVGPreserveAspectRatio.SVG_MEETORSLICE_MEET,
                "initial preserveAspectRatio meetOrSlice");
              assert(!svg.hasAttribute("preserveAspectRatio"),
                "preserveAspectRatio getter does not create attribute");

              svg.setAttribute("preserveAspectRatio", "xMinYMax slice");
              assert(baseAspectRatio.align ===
                SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMINYMAX,
                "cached base aspect ratio tracks content attribute");
              assert(animAspectRatio.meetOrSlice ===
                SVGPreserveAspectRatio.SVG_MEETORSLICE_SLICE,
                "cached animated aspect ratio tracks content attribute");
              baseAspectRatio.align =
                SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMAXYMIN;
              baseAspectRatio.meetOrSlice = SVGPreserveAspectRatio.SVG_MEETORSLICE_SLICE;
              assert(svg.getAttribute("preserveAspectRatio") === "xMaxYMin slice",
                "base aspect ratio mutation reflects canonical syntax");
              assert(animAspectRatio.align ===
                SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMAXYMIN,
                "animated aspect ratio tracks base mutation");
              baseAspectRatio.align = SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_UNKNOWN;
              baseAspectRatio.meetOrSlice = SVGPreserveAspectRatio.SVG_MEETORSLICE_UNKNOWN;
              assert(svg.getAttribute("preserveAspectRatio") === "xMaxYMin slice",
                "unknown enumeration assignments are ignored");
              throws(() => { animAspectRatio.align = 1; }, "NoModificationAllowedError",
                "animated aspect ratio align is read-only");
              throws(() => { animAspectRatio.meetOrSlice = 1; },
                "NoModificationAllowedError", "animated aspect ratio meetOrSlice is read-only");
              const alignments = [
                "none", "xMinYMin", "xMidYMin", "xMaxYMin", "xMinYMid", "xMidYMid",
                "xMaxYMid", "xMinYMax", "xMidYMax", "xMaxYMax",
              ];
              for (const [index, align] of alignments.entries()) {
                svg.setAttribute("preserveAspectRatio", `${align} slice`);
                const mode = align === "none" ? 1 : 2;
                assert(baseAspectRatio.align === index + 1 && animAspectRatio.meetOrSlice === mode,
                  `read alignment ${align}`);
                baseAspectRatio.align = 6;
                baseAspectRatio.meetOrSlice = 2;
                baseAspectRatio.align = index + 1;
                assert(svg.getAttribute("preserveAspectRatio") === `${align} slice` &&
                  animAspectRatio.align === index + 1, `write alignment ${align}`);
              }
              svg.setAttribute("preserveAspectRatio", "none slice");
              assert(baseAspectRatio.meetOrSlice === 1, "none ignores an authored slice mode");
              baseAspectRatio.meetOrSlice = 2;
              assert(svg.getAttribute("preserveAspectRatio") === "none slice" &&
                baseAspectRatio.meetOrSlice === 2 && animAspectRatio.meetOrSlice === 2,
                "a live slice mode survives identical reflected text");
              svg.setAttribute("preserveAspectRatio", "none slice");
              assert(baseAspectRatio.meetOrSlice === 1, "same-text attribute writes reparse the mode");
              for (const invalid of ["invalid", "xMinYMin slice extra", "none,"]) {
                svg.setAttribute("preserveAspectRatio", invalid);
                assert(baseAspectRatio.align ===
                  SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMIDYMID &&
                  animAspectRatio.meetOrSlice === SVGPreserveAspectRatio.SVG_MEETORSLICE_MEET,
                  `invalid preserveAspectRatio uses the initial value for ${invalid}`);
              }
              svg.removeAttribute("preserveAspectRatio");
              assert(baseAspectRatio.align ===
                SVGPreserveAspectRatio.SVG_PRESERVEASPECTRATIO_XMIDYMID,
                "removed preserveAspectRatio uses the initial value");

              const constants = [
                ["SVG_PRESERVEASPECTRATIO_UNKNOWN", 0],
                ["SVG_PRESERVEASPECTRATIO_NONE", 1],
                ["SVG_PRESERVEASPECTRATIO_XMINYMIN", 2],
                ["SVG_PRESERVEASPECTRATIO_XMIDYMIN", 3],
                ["SVG_PRESERVEASPECTRATIO_XMAXYMIN", 4],
                ["SVG_PRESERVEASPECTRATIO_XMINYMID", 5],
                ["SVG_PRESERVEASPECTRATIO_XMIDYMID", 6],
                ["SVG_PRESERVEASPECTRATIO_XMAXYMID", 7],
                ["SVG_PRESERVEASPECTRATIO_XMINYMAX", 8],
                ["SVG_PRESERVEASPECTRATIO_XMIDYMAX", 9],
                ["SVG_PRESERVEASPECTRATIO_XMAXYMAX", 10],
                ["SVG_MEETORSLICE_UNKNOWN", 0],
                ["SVG_MEETORSLICE_MEET", 1],
                ["SVG_MEETORSLICE_SLICE", 2],
              ];
              for (const [name, value] of constants) {
                assert(SVGPreserveAspectRatio[name] === value, `constructor ${name}`);
                assert(SVGPreserveAspectRatio.prototype[name] === value, `prototype ${name}`);
              }

              const viewBoxDescriptor = Object.getOwnPropertyDescriptor(
                SVGSVGElement.prototype,
                "viewBox",
              );
              throws(() => viewBoxDescriptor.get.call(document.createElementNS(ns, "rect")),
                "TypeError", "viewBox receiver brand");
              throws(() => imageDescriptor.get.call(document.createElementNS(ns, "rect")),
                "TypeError", "image preserveAspectRatio receiver brand");
              const animatedRectDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedRect.prototype,
                "baseVal",
              );
              throws(() => animatedRectDescriptor.get.call({}), "TypeError",
                "animated rectangle receiver brand");
              const alignDescriptor = Object.getOwnPropertyDescriptor(
                SVGPreserveAspectRatio.prototype,
                "align",
              );
              throws(() => alignDescriptor.get.call({}), "TypeError",
                "preserveAspectRatio receiver brand");
              return "ok";
            })()
            "#,
        )
        .expect("SVG fit-to-view-box reflection probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_view_box_rects_preserve_native_float_and_reentrant_setter_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://svg-view-box-native-rect.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const throws = (callback, name) => {
                try { callback(); } catch (error) {
                  assert(error.name === name, `expected ${name}, got ${error.name}`);
                  return;
                }
                throw new Error(`expected ${name}`);
              };
              const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
              const fields = ["x", "y", "width", "height"];
              const values = rect => fields.map(field => rect[field]);
              svg.setAttribute("viewBox", "1.2 2.4 3.6 4.8");
              const base = svg.viewBox.baseVal;
              const anim = svg.viewBox.animVal;
              const assertValues = expected => {
                for (const rect of [base, anim]) {
                  assert(JSON.stringify(values(rect)) === JSON.stringify(expected.map(Math.fround)),
                    `float values: ${values(rect)}`);
                }
              };
              assertValues([1.2, 2.4, 3.6, 4.8]);
              svg.setAttribute("viewBox", "5.5 6.6 7.7 8.8");
              assertValues([5.5, 6.6, 7.7, 8.8]);
              base.x = "1.2";
              base.width = 1e20;
              assertValues([1.2, 6.6, 1e20, 8.8]);
              const reflected = svg.getAttribute("viewBox");
              assert(JSON.stringify(reflected.split(" ").map(Number).map(Math.fround)) ===
                JSON.stringify(values(base)), "float serialization round trip");
              for (const invalid of [NaN, Infinity, -Infinity, 1e40, undefined, Symbol()]) {
                throws(() => { base.x = invalid; }, "TypeError");
                assert(svg.getAttribute("viewBox") === reflected,
                  "rejected float assignment preserves the attribute");
              }
              throws(() => { anim.width = 1; }, "NoModificationAllowedError");
              const domRectX = Object.getOwnPropertyDescriptor(DOMRect.prototype, "x");
              throws(() => domRectX.get.call(base), "TypeError");
              throws(() => domRectX.set.call(anim, 7), "TypeError");
              assert(svg.getAttribute("viewBox") === reflected,
                "read-only and foreign-interface setters preserve the attribute");

              base.x = {
                valueOf() {
                  svg.setAttribute("viewBox", "10 20 30 40");
                  return 9;
                }
              };
              assert(svg.getAttribute("viewBox") === "9 20 30 40",
                "numeric coercion preserves reentrant changes to the other fields");
              assertValues([9, 20, 30, 40]);
              svg.setAttribute("viewBox", "0 0 1e40 1");
              assertValues([0, 0, 0, 0]);
              return "ok";
            })()
            "#,
        )
        .expect("native SVG viewBox rectangle probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn replaced_svg_lists_mark_every_animated_item_read_only() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const ns = 'http://www.w3.org/2000/svg';
        const text = document.createElementNS(ns, 'text');
        const polygon = document.createElementNS(ns, 'polygon');
        for (const [node, name, animated, writable, field, raw] of [
            [text, 'x', text.x.animVal, text.x.baseVal, 'value', '2 4'],
            [text, 'rotate', text.rotate.animVal, text.rotate.baseVal, 'value', '2 4'],
            [polygon, 'points', polygon.animatedPoints, polygon.points, 'x', '2,3 4,5']
        ]) {
            node.setAttribute(name, raw);
            for (let i = 0; i < 2; ++i) {
                try { animated.getItem(i)[field] = 9; return name + ': writable'; }
                catch (error) { if (error.name !== 'NoModificationAllowedError') return name + ':' + error.name; }
            }
            writable.getItem(1)[field] = 8;
            if (animated.getItem(1)[field] !== 8 || animated.getItem(0)[field] !== 2) return name + ': owner';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn retained_svg_animated_value_lists_track_edits_and_reject_item_writes() {
    let mut vm = new_storage_html_test_vm(
        "https://retained-svg-animated-value-lists-track-edits-and-reject-item-writes.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const text = document.createElementNS("http://www.w3.org/2000/svg", "text");
          for (const name of ["x", "rotate"]) {
            text.setAttribute(name, "10 20");
            const { baseVal, animVal } = text[name];
            const item = animVal[0];
            if (item === baseVal[0] || item.value !== 10) return false;
            for (const [value, expected] of [[5, "NoModificationAllowedError"], [1e40, "TypeError"]]) {
              try { item.value = value; return false; }
              catch (error) { if (error.name !== expected) return false; }
            }
            baseVal.removeItem(0);
            if (animVal.length !== 1 || animVal.getItem(0).value !== 20) return false;
            text.setAttribute(name, "11 22 33");
            if (animVal[2].value !== 33 || animVal !== text[name].animVal) return false;
            text.removeAttribute(name);
            if (animVal.numberOfItems !== 0 || animVal[0] !== undefined) return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_filter_pairs_and_stop_percentages_follow_their_numeric_grammar() {
    let mut vm = new_parsed_test_vm("https://elements.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        const ns = 'http://www.w3.org/2000/svg';
        const shadow = document.createElementNS(ns, 'feDropShadow');
        const x = shadow.stdDeviationX;
        const y = shadow.stdDeviationY;
        for (const [raw, a, b] of [[' 3\t4 ', 3, 4], ['5, 6',5,6], ['7',7,7],
             ['3,',2,2], ['3, 4, ',2,2], ['3,,4',2,2], ['3 4 5',2,2], ['3-4',2,2]]) {
            shadow.setAttribute('stdDeviation', raw);
            if (x.baseVal !== a || y.animVal !== b || shadow.getAttribute('stdDeviation') !== raw)
                return raw;
        }
        const stop = document.createElementNS(ns, 'stop');
        const offset = stop.offset;
        for (const raw of ['50 %', '50\t%', '50\n%']) {
            stop.setAttribute('offset', '50%');
            if (offset.baseVal !== 0.5) return 'valid percentage';
            stop.setAttribute('offset', raw);
            if (offset.baseVal !== 0 || stop.getAttribute('offset') !== raw) return raw;
        }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_and_html_fetch_priority_share_keyword_and_namespace_rules() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {
        const svg = 'http://www.w3.org/2000/svg';
        for (const el of [document.createElementNS(svg, 'image'), document.createElementNS(svg, 'script'),
                          document.createElement('img'), document.createElement('script')]) {
            el.setAttributeNS('urn:other', 'fetchpriority', 'high');
            if (el.fetchPriority !== 'auto') return el.localName + ' default';
            for (const [raw, expected] of [['hIgH', 'high'], ['LOW', 'low'], [' low', 'auto']]) {
                el.fetchPriority = raw;
                if (el.getAttributeNS(null, 'fetchpriority') !== raw || el.fetchPriority !== expected)
                    return el.localName + ' ' + raw;
            }
            el.removeAttributeNS(null, 'fetchpriority');
            if (el.fetchPriority !== 'auto') return 'removed';
        }
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn svg_animated_numbers_reflect_filter_and_stop_content_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-number.test/",
        "<!doctype html><html><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const ns = "http://www.w3.org/2000/svg";
              const cases = [
                ["feFuncA", SVGFEFuncAElement, SVGComponentTransferFunctionElement, [
                  ["slope", "slope", 1], ["intercept", "intercept", 0],
                  ["amplitude", "amplitude", 1], ["exponent", "exponent", 1],
                  ["offset", "offset", 0],
                ]],
                ["feComposite", SVGFECompositeElement, SVGFECompositeElement, [
                  ["k1", "k1", 0], ["k2", "k2", 0],
                  ["k3", "k3", 0], ["k4", "k4", 0],
                ]],
                ["feConvolveMatrix", SVGFEConvolveMatrixElement,
                  SVGFEConvolveMatrixElement, [
                    ["divisor", "divisor", 1], ["bias", "bias", 0],
                    ["kernelUnitLengthX", "kernelUnitLength", 0],
                    ["kernelUnitLengthY", "kernelUnitLength", 0],
                  ]],
                ["feDiffuseLighting", SVGFEDiffuseLightingElement,
                  SVGFEDiffuseLightingElement, [
                    ["surfaceScale", "surfaceScale", 1],
                    ["diffuseConstant", "diffuseConstant", 1],
                    ["kernelUnitLengthX", "kernelUnitLength", 0],
                    ["kernelUnitLengthY", "kernelUnitLength", 0],
                  ]],
                ["feDisplacementMap", SVGFEDisplacementMapElement,
                  SVGFEDisplacementMapElement, [["scale", "scale", 0]]],
                ["feDistantLight", SVGFEDistantLightElement,
                  SVGFEDistantLightElement, [
                    ["azimuth", "azimuth", 0], ["elevation", "elevation", 0],
                  ]],
                ["feDropShadow", SVGFEDropShadowElement, SVGFEDropShadowElement, [
                  ["dx", "dx", 2], ["dy", "dy", 2],
                  ["stdDeviationX", "stdDeviation", 2],
                  ["stdDeviationY", "stdDeviation", 2],
                ]],
                ["feGaussianBlur", SVGFEGaussianBlurElement,
                  SVGFEGaussianBlurElement, [
                    ["stdDeviationX", "stdDeviation", 0],
                    ["stdDeviationY", "stdDeviation", 0],
                  ]],
                ["feMorphology", SVGFEMorphologyElement, SVGFEMorphologyElement, [
                  ["radiusX", "radius", 0], ["radiusY", "radius", 0],
                ]],
                ["feOffset", SVGFEOffsetElement, SVGFEOffsetElement, [
                  ["dx", "dx", 0], ["dy", "dy", 0],
                ]],
                ["fePointLight", SVGFEPointLightElement, SVGFEPointLightElement, [
                  ["x", "x", 0], ["y", "y", 0], ["z", "z", 0],
                ]],
                ["feSpecularLighting", SVGFESpecularLightingElement,
                  SVGFESpecularLightingElement, [
                    ["surfaceScale", "surfaceScale", 1],
                    ["specularConstant", "specularConstant", 1],
                    ["specularExponent", "specularExponent", 1],
                    ["kernelUnitLengthX", "kernelUnitLength", 0],
                    ["kernelUnitLengthY", "kernelUnitLength", 0],
                  ]],
                ["feSpotLight", SVGFESpotLightElement, SVGFESpotLightElement, [
                  ["x", "x", 0], ["y", "y", 0], ["z", "z", 0],
                  ["pointsAtX", "pointsAtX", 0], ["pointsAtY", "pointsAtY", 0],
                  ["pointsAtZ", "pointsAtZ", 0],
                  ["specularExponent", "specularExponent", 1],
                  ["limitingConeAngle", "limitingConeAngle", 0],
                ]],
                ["feTurbulence", SVGFETurbulenceElement, SVGFETurbulenceElement, [
                  ["baseFrequencyX", "baseFrequency", 0],
                  ["baseFrequencyY", "baseFrequency", 0], ["seed", "seed", 0],
                ]],
                ["stop", SVGStopElement, SVGStopElement, [["offset", "offset", 0]]],
              ];

              assert(typeof SVGAnimatedNumber === "function", "constructor exposed");
              let illegalConstructor = false;
              try {
                new SVGAnimatedNumber();
              } catch (error) {
                illegalConstructor = error instanceof TypeError;
              }
              assert(illegalConstructor, "illegal constructor");

              const baseDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedNumber.prototype,
                "baseVal",
              );
              const animDescriptor = Object.getOwnPropertyDescriptor(
                SVGAnimatedNumber.prototype,
                "animVal",
              );
              assert(typeof baseDescriptor.get === "function" &&
                typeof baseDescriptor.set === "function", "baseVal descriptor");
              assert(typeof animDescriptor.get === "function" && animDescriptor.set === undefined,
                "animVal descriptor");

              for (const [tag, constructor, owner, properties] of cases) {
                const element = document.createElementNS(ns, tag);
                assert(element instanceof constructor, `${tag} interface`);
                for (const [property, attribute, initial] of properties) {
                  const descriptor = Object.getOwnPropertyDescriptor(owner.prototype, property);
                  assert(typeof descriptor.get === "function" && descriptor.set === undefined,
                    `${owner.name}.${property} descriptor`);
                  assert(descriptor.enumerable && descriptor.configurable,
                    `${owner.name}.${property} descriptor flags`);

                  const animated = element[property];
                  assert(animated instanceof SVGAnimatedNumber, `${tag}.${property} interface`);
                  assert(element[property] === animated, `${tag}.${property} SameObject`);
                  assert(animated.baseVal === initial && animated.animVal === initial,
                    `${tag}.${property} initial value`);

                  element.setAttribute(attribute, "42");
                  assert(animated.baseVal === 42 && animated.animVal === 42,
                    `${tag}.${property} live content update`);
                  element.setAttribute(attribute, "foobar");
                  assert(animated.baseVal === initial && animated.animVal === initial,
                    `${tag}.${property} invalid fallback`);
                  element.removeAttribute(attribute);
                  assert(animated.baseVal === initial && animated.animVal === initial,
                    `${tag}.${property} removed fallback`);
                }
              }

              const gaussian = document.createElementNS(ns, "feGaussianBlur");
              const deviationX = gaussian.stdDeviationX;
              const deviationY = gaussian.stdDeviationY;
              gaussian.setAttribute("stdDeviation", "5");
              assert(deviationX.baseVal === 5 && deviationY.baseVal === 5,
                "single optional-number value");
              gaussian.setAttribute("stdDeviation", "5, 7");
              assert(deviationX.baseVal === 5 && deviationY.baseVal === 7,
                "paired optional-number values");
              deviationX.baseVal = 3;
              assert(gaussian.getAttribute("stdDeviation") === "3 7",
                "first pair component reflection");
              deviationY.baseVal = 9;
              assert(gaussian.getAttribute("stdDeviation") === "3 9" &&
                deviationX.baseVal === 3 && deviationY.animVal === 9,
                "second pair component reflection");

              const shadow = document.createElementNS(ns, "feDropShadow");
              const x = shadow.stdDeviationX;
              const y = shadow.stdDeviationY;
              for (const raw of ["3,", "3, 4, ", "3,,4", "3 4 5", "3-4"]) {
                shadow.setAttribute("stdDeviation", " 3\t4 ");
                assert(x.baseVal === 3 && y.baseVal === 4, "space-separated pair");
                shadow.setAttribute("stdDeviation", raw);
                assert(x.baseVal === 2 && y.baseVal === 2 &&
                  shadow.getAttribute("stdDeviation") === raw, "invalid pair: " + raw);
              }

              const specular = document.createElementNS(ns, "feSpecularLighting");
              const surfaceScale = specular.surfaceScale;
              surfaceScale.baseVal = -1;
              assert(surfaceScale.baseVal === -1 && surfaceScale.animVal === -1 &&
                specular.getAttribute("surfaceScale") === "-1", "scalar reflection");
              surfaceScale.baseVal = 300;
              for (const invalid of ["aString", NaN, Infinity, specular]) {
                let rejected = false;
                try {
                  surfaceScale.baseVal = invalid;
                } catch (error) {
                  rejected = error instanceof TypeError;
                }
                assert(rejected && surfaceScale.baseVal === 300,
                  "restricted float rejects invalid values");
              }

              const stop = document.createElementNS(ns, "stop");
              const stopOffset = stop.offset;
              for (const raw of ["50 %", "50\t%", "50\n%"]) {
                stop.setAttribute("offset", "0.5");
                stop.setAttribute("offset", raw);
                assert(stopOffset.baseVal === 0 && stop.getAttribute("offset") === raw,
                  "invalid offset: " + raw);
              }
              stop.setAttribute("offset", "50%");
              assert(stopOffset.baseVal === 0.5, "percentage offset");
              stop.setAttribute("offset", " 50% ");
              assert(stopOffset.baseVal === 0.5 && stopOffset.animVal === 0.5,
                "stop percentage content value");
              stopOffset.baseVal = 0.25;
              assert(stop.getAttribute("offset") === "0.25", "stop number reflection");

              let incompatibleAnimatedReceiver = false;
              try {
                baseDescriptor.get.call({});
              } catch (error) {
                incompatibleAnimatedReceiver = error instanceof TypeError;
              }
              assert(incompatibleAnimatedReceiver, "animated number receiver brand");

              const k1Descriptor = Object.getOwnPropertyDescriptor(
                SVGFECompositeElement.prototype,
                "k1",
              );
              let incompatibleElementReceiver = false;
              try {
                k1Descriptor.get.call(specular);
              } catch (error) {
                incompatibleElementReceiver = error instanceof TypeError;
              }
              assert(incompatibleElementReceiver, "element receiver brand");
              return "ok";
            })()
            "#,
        )
        .expect("SVG animated number probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_length_wrappers_share_the_native_value_and_units() {
    let mut vm = new_storage_html_test_vm(
        "https://svg-length-wrappers-share-the-native-value-and-units.test/",
    );
    vm.eval(
        r#"
globalThis.rectForLength = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
rectForLength.setAttribute('width', '12px');
globalThis.nativeItem = rectForLength.width.baseVal;
"#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let target = global
            .get(scope, crate::util::v8str(scope, "nativeItem").into())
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
    let result = vm.eval(r#"
        (() => {
          if (wrapped.value !== 12 || wrapped.valueAsString !== '12px') return false;
          wrapped.newValueSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_IN, 1);
          if (nativeItem.value !== 96 || wrapped.unitType !== SVGLength.SVG_LENGTHTYPE_IN) return false;
          wrapped.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PX);
          wrapped.valueInSpecifiedUnits = 25;
          if (rectForLength.getAttribute('width') !== '25px') return false;
          rectForLength.setAttribute('width', '42px');
          if (wrapped.value !== 42) return false;
          try { rectForLength.width.animVal.value = 2; } catch (e) {
            return e.name === 'NoModificationAllowedError';
          }
          return false;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_lengths_preserve_specified_units_and_resolve_live_context() {
    let mut vm = new_parsed_test_vm(
        "https://svg-length-context.test/",
        r#"<!doctype html>
        <html style="font-size:20px;line-height:24px">
          <body>
            <svg id="svg" width="150" height="50" viewBox="0 0 150 50">
              <rect id="rect" style="font-size:12px"/>
              <text id="text" x="10ch" style="font-size:20px"></text>
              <text id="cap" x="10cap" style="font-size:20px"></text>
              <text id="ic" x="10ic" style="font-size:20px"></text>
              <text id="lh" x="10lh" style="font-size:20px;line-height:24px"></text>
              <text id="rlh" x="10rlh" style="font-size:10px"></text>
              <rect id="rem" x="5rem"/>
              <rect id="viewport" x="10vw"/>
            </svg>
          </body>
        </html>"#,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const close = (actual, expected, tolerance = 1e-6) =>
                Math.abs(actual - Math.fround(expected)) <= tolerance;
              const svg = document.getElementById("svg");

              const standalone = svg.createSVGLength();
              standalone.valueAsString = "48px";
              standalone.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_CM);
              assert(standalone.valueAsString === "1.27cm",
                `absolute serialization: ${standalone.valueAsString}`);
              assert(close(standalone.valueInSpecifiedUnits, 1.27),
                "absolute specified value");
              assert(close(standalone.value, 48), "absolute user value");
              standalone.value = 96;
              assert(close(standalone.valueInSpecifiedUnits, 2.54),
                "value setter preserves unit");
              standalone.valueInSpecifiedUnits = 1;
              assert(standalone.value === Math.fround(96 / 2.54),
                "specified setter resolves user value");

              standalone.valueAsString = "40q";
              assert(standalone.unitType === SVGLength.SVG_LENGTHTYPE_UNKNOWN,
                "modern unit type");
              assert(standalone.value === Math.fround(96 / 2.54), "quarter millimeter value");
              standalone.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_MM);
              assert(standalone.valueAsString === "10mm", "quarter millimeter conversion");

              const rect = document.getElementById("rect");
              const x = rect.x.baseVal;
              x.valueAsString = "3px";
              x.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_PERCENTAGE);
              assert(x.valueAsString === "2%" && close(x.value, 3),
                `percentage conversion uses SVG viewport: ${x.valueAsString}|${x.value}|${x.valueInSpecifiedUnits}`);
              x.valueAsString = "6px";
              x.convertToSpecifiedUnits(SVGLength.SVG_LENGTHTYPE_EMS);
              assert(x.valueAsString === "0.5em" && close(x.value, 6),
                "em conversion uses owner font size");

              svg.removeAttribute("viewBox");
              x.valueAsString = "50%";
              assert(close(x.value, 75), "initial percentage basis");
              svg.width.baseVal.value = 300;
              assert(close(x.value, 150), "live percentage basis");

              const ch = document.getElementById("text").x.baseVal[0];
              assert(ch.unitType === SVGLength.SVG_LENGTHTYPE_UNKNOWN,
                "list modern unit type");
              assert(close(ch.value, 100), "ch resolves from owner font size");
              ch.value = 200;
              assert(close(ch.valueInSpecifiedUnits, 20), "ch reverse conversion");

              for (const [id, expected] of [
                ["cap", 140],
                ["ic", 200],
                ["lh", 240],
                ["rlh", 240],
                ["rem", 100],
              ]) {
                const modern = document.getElementById(id).x.baseVal[0] ??
                  document.getElementById(id).x.baseVal;
                assert(modern.unitType === SVGLength.SVG_LENGTHTYPE_UNKNOWN,
                  `${id} unit type`);
                assert(close(modern.value, expected), `${id} context value`);
                const specified = modern.valueInSpecifiedUnits;
                modern.value = expected * 2;
                assert(close(modern.valueInSpecifiedUnits, specified * 2),
                  `${id} reverse conversion`);
              }

              const viewport = document.getElementById("viewport").x.baseVal;
              const viewportValue = viewport.value;
              viewport.value = viewportValue * 2;
              assert(close(viewport.valueInSpecifiedUnits, 20),
                "viewport reverse conversion");
              return "ok";
            })()
            "#,
        )
        .expect("SVG length context probe should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn svg_anchor_target_retains_a_live_animated_string() {
    let mut vm =
        new_storage_html_test_vm("https://svg-anchor-target-retains-a-live-animated-string.test/");
    let result = vm.eval(r#"
        (() => {
          const descriptor = Object.getOwnPropertyDescriptor(SVGAElement.prototype, 'target');
          if (!descriptor || descriptor.set !== undefined || !descriptor.enumerable) return false;
          for (const doc of [document, document.implementation.createHTMLDocument('')]) {
            const anchor = doc.createElementNS('http://www.w3.org/2000/svg', 'a');
            const target = anchor.target;
            if (!(target instanceof SVGAnimatedString) || target.baseVal !== '' || target === anchor.href) return false;
            anchor.setAttribute('target', '\ud83c\udf31frame');
            if (target.baseVal !== '\ud83c\udf31frame' || target.animVal !== target.baseVal) return false;
            target.baseVal = '_blank';
            if (anchor.getAttribute('target') !== '_blank' || target.animVal !== '_blank') return false;
            anchor.removeAttribute('target');
            if (anchor.target !== target || target.animVal !== '' || target.baseVal !== '') return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_switch_and_mpath_use_native_interfaces_and_live_href() {
    let mut vm = new_parsed_test_vm("https://svg-switch-mpath.test/", "<body></body>");
    assert_eq!(
        vm.eval(include_str!("svg_switch_mpath.js"))
            .expect("SVG switch and mpath fixture should evaluate"),
        "true"
    );
}

#[test]
fn svg_animation_elements_use_native_interfaces_and_event_handlers() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animation.test/",
        "<body><iframe id=child></iframe></body>",
    );
    vm.eval(include_str!("svg_animation_interfaces.js"))
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(__nodeReplacementResults.failures)")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_animated_integers_use_native_identity_in_windowless_and_child_documents() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animated-integer.test/",
        "<!doctype html><html><body><iframe></iframe></body></html>",
    );
    assert_eq!(vm.eval(r#"(() => {
      const ns = 'http://www.w3.org/2000/svg';
      const child = document.querySelector('iframe').contentWindow;
      const check = (ok, label) => { if (!ok) throw Error(label); };
      for (const realm of [window, child]) {
        for (const doc of [realm.document, realm.document.implementation.createHTMLDocument('')]) {
          const filter = doc.createElementNS(ns, 'feConvolveMatrix');
          const getter = Object.getOwnPropertyDescriptor(window.SVGFEConvolveMatrixElement.prototype, 'orderX').get;
          const value = getter.call(filter);
          check(value instanceof realm.SVGAnimatedInteger, 'producer realm');
          check(value === filter.orderX && value.baseVal === 3, 'retained native identity');
          filter.setAttribute('order', '4 6');
          check(value.baseVal === 4 && filter.orderY.baseVal === 6, 'attribute synchronization');
          value.baseVal = 7;
          check(filter.getAttribute('order') === '7 6', 'windowless native reflection');
          filter.removeAttribute('order');
          check(value.baseVal === 3 && value.animVal === 3, 'removed attribute default');
        }
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn element_attribute_values_preserve_utf16_across_native_documents() {
    let mut vm = new_parsed_test_vm(
        "https://attribute-string.test/",
        "<html><body></body></html>",
    );
    assert_eq!(
        vm.eval(include_str!("attribute_string_values.js"))
            .expect("attribute string fixture should evaluate"),
        "true"
    );
}

#[test]
fn svg_animated_values_follow_native_attribute_mutations() {
    let mut vm = new_parsed_test_vm("https://svg-values.test/", "<html><body></body></html>");
    assert_eq!(
        vm.eval(include_str!("svg_animated_values.js"))
            .expect("SVG animated value fixture should evaluate"),
        "true"
    );
}

#[test]
fn namespaced_attribute_values_preserve_utf16_and_namespace_identity() {
    let mut vm = new_parsed_test_vm("https://namespace-utf16.test/", "<body></body>");
    assert_eq!(
        vm.eval(include_str!("namespace_attribute_string_values.js"))
            .expect("namespaced attribute string fixture should evaluate"),
        "true"
    );
}

#[test]
fn svg_animation_time_controls_convert_arguments_without_a_fragment() {
    let mut vm = new_parsed_test_vm(
        "https://svg-animation-timing.test/",
        "<body><iframe id=child></iframe></body>",
    );
    assert_eq!(vm.eval(r#"
    (() => {
      const other = document.getElementById('child').contentWindow;
      for (const realm of [window, other]) {
        const element = document.createElementNS('http://www.w3.org/2000/svg', 'animate');
        for (const name of ['beginElement', 'endElement', 'beginElementAt', 'endElementAt']) {
          let conversions = 0;
          const method = realm.SVGAnimationElement.prototype[name];
          const result = method.call(element, {valueOf() {conversions++; return 0.25;}});
          if (result !== undefined) throw Error(name + ' detached return value');
          if (conversions !== (name.endsWith('At') ? 1 : 0)) throw Error(name + ' argument conversion');
          if (element.getCurrentTime() !== 0) throw Error('detached animation cannot advance the timeline');
          if (name.endsWith('At')) {
            for (const value of [NaN, Infinity, -Infinity, 1e100, Symbol(), 1n]) {
              let error;
              try { method.call(element, value); } catch (caught) { error = caught; }
              if (Object.getPrototypeOf(error) !== realm.TypeError.prototype) throw Error(name + ' invalid float realm');
            }
            let error;
            try { method.call(element); } catch (caught) { error = caught; }
            if (Object.getPrototypeOf(error) !== realm.TypeError.prototype) throw Error(name + ' required argument');
            const sentinel = {};
            try { method.call(element, {valueOf() {throw sentinel;}}); } catch (caught) { error = caught; }
            if (error !== sentinel || element.getCurrentTime() !== 0) throw Error(name + ' original conversion exception');
          }
        }
      }
      return true;
    })()
    "#).unwrap(), "true");
}

#[test]
fn svg_marker_orient_reflects_the_current_content_attribute() {
    let mut vm = new_storage_test_vm("https://marker-orient.test/");
    let observed = vm
        .eval(
            r#"
        (() => {
            const marker = document.createElementNS("http://www.w3.org/2000/svg", "marker");
            const initial = marker.orient;
            marker.setAttribute("orient", "45deg");
            const setByAttribute = marker.orient;
            marker.orient = "auto";
            const setByProperty = marker.getAttribute("orient");
            marker.orient = "90deg";
            const nativeAngle = marker.orientAngle.baseVal.value;
            marker.removeAttribute("orient");
            return JSON.stringify([initial, setByAttribute, setByProperty, marker.orient, nativeAngle]);
        })();
        "#,
        )
        .unwrap();
    assert_eq!(observed, r#"["","45deg","auto","",90]"#);
}

#[test]
fn svg_filter_enumerations_reflect_native_attributes_with_webidl_receiver_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-enums.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("geometry_and_svg/filter_enumerations.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "5744");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_filter_enumerations_accept_registered_native_proxies_for_values_and_elements() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-filter-enum-proxies.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.childWindow = document.querySelector('iframe').contentWindow;
        const doc = childWindow.document.implementation.createHTMLDocument('');
        globalThis.definitions = [
            ['feComposite', 'SVGFECompositeElement', 'operator', 'arithmetic', 6],
            ['feGaussianBlur', 'SVGFEGaussianBlurElement', 'edgeMode', 'wrap', 2],
            ['feConvolveMatrix', 'SVGFEConvolveMatrixElement', 'edgeMode', 'none', 3],
            ['feMorphology', 'SVGFEMorphologyElement', 'operator', 'dilate', 2],
            ['feDisplacementMap', 'SVGFEDisplacementMapElement', 'xChannelSelector', 'A', 4],
        ];
        for (const [tag, , property, keyword] of definitions) {
            const element = doc.createElementNS('http://www.w3.org/2000/svg', tag);
            element.setAttribute(property, keyword);
            globalThis[tag] = element;
            globalThis[tag + 'Value'] = element[property];
        }
        "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for tag in [
            "feComposite",
            "feGaussianBlur",
            "feConvolveMatrix",
            "feMorphology",
            "feDisplacementMap",
        ] {
            for suffix in ["", "Value"] {
                let name = format!("{tag}{suffix}");
                let key = crate::util::v8_string(scope, &name).unwrap();
                let object = global.get(scope, key.into()).unwrap();
                let object = v8::Local::<v8::Object>::try_from(object).unwrap();
                let handler = crate::util::new_null_prototype_object(scope);
                let proxy = v8::Proxy::new(scope, object, handler).unwrap();
                moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
                let key = crate::util::v8_string(scope, &format!("{name}Proxy")).unwrap();
                assert_eq!(
                    global.create_data_property(scope, key.into(), proxy.into()),
                    Some(true)
                );
            }
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            for (const realm of [window, childWindow]) {
                const prototype = realm.SVGAnimatedEnumeration.prototype;
                const base = Object.getOwnPropertyDescriptor(prototype, 'baseVal');
                const anim = Object.getOwnPropertyDescriptor(prototype, 'animVal');
                for (const [tag, iface, property, keyword, expected] of definitions) {
                    const element = globalThis[tag];
                    const value = globalThis[tag + 'Value'];
                    const nativeValue = globalThis[tag + 'ValueProxy'];
                    const getter = Object.getOwnPropertyDescriptor(realm[iface].prototype, property).get;
                    if (getter.call(globalThis[tag + 'Proxy']) !== value ||
                        base.get.call(nativeValue) !== expected || anim.get.call(nativeValue) !== expected) {
                        throw Error('registered proxy lost identity or reflected value');
                    }
                    let conversions = 0;
                    base.set.call(nativeValue, {valueOf() {conversions++; return expected + 65536;}});
                    if (conversions !== 1 || element.getAttribute(property) !== keyword ||
                        value.baseVal !== expected || value.animVal !== expected) throw Error('native proxy writeback');
                    let traps = 0;
                    const author = new Proxy(nativeValue, {
                        get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
                    });
                    const revoked = Proxy.revocable(nativeValue, {}); revoked.revoke();
                    for (const receiver of [author, revoked.proxy, Object.create(nativeValue)]) {
                        for (const fn of [base.get, anim.get, base.set]) {
                            let error;
                            try {fn.call(receiver, {valueOf() {conversions++; return expected;}});}
                            catch (caught) {error = caught;}
                            if (!error || Object.getPrototypeOf(error) !== realm.TypeError.prototype ||
                                conversions !== 1 || traps !== 0) throw Error('invalid proxy receiver');
                        }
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
fn svg_legacy_redraw_methods_convert_arguments_and_leave_the_dom_unchanged() {
    let mut vm = new_parsed_test_vm(
        "https://svg-redraw.test/",
        "<html><body><svg></svg></body></html>",
    );
    let value = vm
        .eval(
            r#"
(() => {
  const svg = document.querySelector('svg');
  let conversions = 0;
  const handleArg = { valueOf() { ++conversions; return 2; } };
  const saved = svg.outerHTML;
  const handle = svg.suspendRedraw(handleArg);
  svg.unsuspendRedraw(handleArg);
  svg.unsuspendRedrawAll();
  svg.forceRedraw();
  return [handle, conversions, svg.outerHTML === saved].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(value, "1|2|true");
}

#[test]
fn borrowed_svg_string_getters_cache_in_the_element_realm() {
    let mut vm = new_storage_html_test_vm(
        "https://borrowed-svg-string-getters-cache-in-the-element-realm.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
          for (const [owner, caller] of [[window, child], [child, window]]) {
            const cases = [
              [caller.SVGElement.prototype, 'className', 'class'],
              [caller.SVGAElement.prototype, 'target', 'target']
            ];
            for (const [proto, key, attr] of cases) {
              const link = owner.document.createElementNS('http://www.w3.org/2000/svg', 'a');
              link.setAttribute(attr, 'before');
              const value = Object.getOwnPropertyDescriptor(proto, key).get.call(link);
              if (!(value instanceof owner.SVGAnimatedString) || value !== link[key]) return false;
              if (value.baseVal !== 'before') return false;
              link.setAttribute(attr, 'updated');
              if (value.baseVal !== 'updated') return false;
              value.baseVal = 'after';
              if (link.getAttribute(attr) !== 'after') return false;
            }
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn svg_anchor_rel_list_forwards_to_the_live_rel_attribute() {
    let mut vm = new_storage_html_test_vm("https://svg-anchor-rel-list.test/");
    let result = vm.eval(r##"
        (() => {
            const a = document.createElementNS('http://www.w3.org/2000/svg', 'a');
            const list = a.relList;
            if (!(list instanceof DOMTokenList) || list === a.classList || !Object.hasOwn(SVGAElement.prototype, 'relList')) return 'prototype';
            a.rel = 'tag next tag';
            if (list.length !== 2 || list[0] !== 'tag') return 'read';
            a.relList = 'other';
            if (list !== a.relList || list.value !== 'other') return 'forwarding';
            list.add('next');
            if (a.rel !== 'other next' || a.getAttribute('rel') !== a.rel) return 'write';
            if (!list.supports('OpEnEr') || list.supports('stylesheet')) return 'tokens';
            a.removeAttribute('rel');
            return list.length === 0 && list === a.relList ? 'ok' : 'removed';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
