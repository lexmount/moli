use super::*;

#[cfg(feature = "devtools")]
#[test]
fn inspector_runtime_evaluate_uses_child_context_window_surface() {
    let mut vm = new_storage_test_vm("https://inspector-child-window-viewport.test/");
    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.style.width = '300px';
  frame.style.height = '65px';
  frame.src = 'data:text/html,<!doctype html><body>cross-origin child</body>';
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("Inspector child Window viewport setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("Inspector child Window viewport realm should materialize");
    let child_context_ptr = {
        let realm = vm
            .child_frame_realm_store
            .get(&child_context_id)
            .expect("Inspector child Window viewport realm record should exist");
        &realm.context as *const v8::Global<v8::Context>
    };
    vm.with_context_scope_by_ptr(child_context_ptr, |scope, _host_ptr| {
        let global = scope.get_current_context().global(scope);
        let function = v8::Function::builder(inspector_active_child_window_scope_callback)
            .build(scope)
            .ok_or_else(|| anyhow::anyhow!("failed to create Inspector owner-scope probe"))?;
        let _ = global.define_own_property(
            scope,
            crate::util::v8str(scope, "__inspectorActiveChildWindowScope").into(),
            function.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        Ok(())
    })
    .expect("Inspector child owner-scope probe should install");

    let messages = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 41,
                "method": "Runtime.evaluate",
                "params": {
                    "contextId": child_context_id,
                    "expression": r#"(async () => {
                      await Promise.resolve();
                      return [
                        __inspectorActiveChildWindowScope(),
                        innerWidth,
                        innerHeight,
                        matchMedia('(width: 300px)').matches,
                        matchMedia('(prefers-reduced-motion: no-preference)').matches
                      ].join('|');
                    })()"#,
                    "awaitPromise": true,
                    "returnByValue": true
                }
            })
            .to_string(),
        )
        .expect("Runtime.evaluate should dispatch to the child execution context");
    let response = messages
        .iter()
        .find(|message| message["id"] == serde_json::json!(41))
        .expect("Runtime.evaluate should return a response");

    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!("true|300|65|true|true"),
        "Inspector dispatch must establish the same child browsing-context owner scope as page script execution"
    );

    let top_result = vm
        .eval("[innerWidth, innerHeight].join('|')")
        .expect("top Window viewport should remain top-level after Inspector child evaluation");
    assert_eq!(top_result, "1920|1080");
}

#[cfg(feature = "devtools")]
#[test]
fn inspector_default_runtime_evaluate_masks_ambient_child_owner_scope() {
    let mut vm = new_storage_test_vm("https://inspector-top-window-viewport.test/");
    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.style.width = '300px';
  frame.style.height = '65px';
  frame.src = 'data:text/html,<!doctype html><body>child owner</body>';
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("Inspector top Window viewport setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();
    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("Inspector child owner realm should materialize");
    let child_handle = vm
        .child_frame_realm_store
        .get(&child_context_id)
        .expect("Inspector child owner realm record should exist")
        .child_handle;
    let top_context_ptr =
        &vm.current_main_world().unwrap().context as *const v8::Global<v8::Context>;
    vm.with_context_scope_by_ptr(top_context_ptr, |scope, _host_ptr| {
        let _previous =
            crate::native_bridge::enter_active_child_window_scope(scope, Some(child_handle));
        Ok(())
    })
    .expect("ambient child owner scope should install");

    let messages = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 42,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": "[innerWidth, innerHeight].join('|')",
                    "returnByValue": true
                }
            })
            .to_string(),
        )
        .expect("default Runtime.evaluate should dispatch");
    let response = messages
        .iter()
        .find(|message| message["id"] == serde_json::json!(42))
        .expect("default Runtime.evaluate should return a response");
    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!("1920|1080"),
        "the default Inspector realm must mask an unrelated ambient child owner"
    );

    let restored = vm
        .with_context_scope_by_ptr(top_context_ptr, |scope, _host_ptr| {
            let restored = crate::native_bridge::active_child_window_handle(scope);
            let _previous = crate::native_bridge::enter_active_child_window_scope(scope, None);
            Ok(restored)
        })
        .expect("ambient child owner scope should be inspectable");
    assert_eq!(restored, Some(child_handle));
}

#[test]
fn css_unit_serialization_rounds_once_without_changing_the_stored_double() {
    let mut vm = new_parsed_test_vm(
        "https://computed-css-unit-number-string.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  for (const [number,expected] of [[1234567,'1.23457e+06'],[0.123456789,'0.123457'],
       [0.000001,'1e-06'],[0.0001,'0.0001'],[-0,'0'],[9.999999,'10']]) {
    const value=new CSSUnitValue(number,'px');
    if (String(value)!==expected+'px' || value.value!==number) return String(number);
  }
  const x=new CSSUnitValue(.123456789,'number');
  if (String(x)!=='0.123457') return 'number';
  const element=document.body;
  element.style.opacity='.7';
  if (String(element.computedStyleMap().get('opacity'))!=='0.7') return 'computed';
  return 'ok';
})()
"##,
        )
        .expect("serialize CSS unit values with CSS numeric precision");
    assert_eq!(result, "ok");
}

#[test]
fn single_token_computed_shorthands_keep_the_base_style_value_type() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-opaque-single-token.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  const map = el.computedStyleMap();
  el.style.cssText = 'margin: 5px; overflow: hidden; border-style: solid';
  const opaque = name => Object.getPrototypeOf(map.get(name)) === CSSStyleValue.prototype;
  return [
    opaque('margin'), opaque('overflow'), opaque('border-style'),
    map.get('margin-left') instanceof CSSUnitValue,
    map.get('overflow-x') instanceof CSSKeywordValue,
    String(map.get('margin')), map.getAll('overflow').length,
  ].join('|');
})()
"#,
        )
        .expect("keep single-token shorthands opaque in computed style maps");
    assert_eq!(result, "true|true|true|true|true|5px|1");
}

#[test]
fn computed_style_map_reifies_background_and_mask_layers_independently() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-size-layers.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
(() => {
  const el = document.body;
  const map = el.computedStyleMap();
  for (const name of ['background-size', 'mask-size']) {
    el.style.setProperty(name, '25% auto, 12px 17px, auto 14px, contain, auto, calc(50% + 2px) auto, 5px');
    const values = map.getAll(name);
    const css = getComputedStyle(el).getPropertyValue(name).split(', ');
    if (values.length !== 7 || css.length !== 7) return name + ': ' + values;
    if (map.get(name).value !== 25 || values[0].unit !== 'percent' ||
        values[6].value !== 5 || values[6].unit !== 'px') return name + ' units';
    if (values[3].value !== 'contain' || values[4].value !== 'auto') return name + ' keywords';
    if (!(values[5] instanceof CSSMathSum) || String(values[5]) !== 'calc(50% + 2px)') return name + ' math';
    for (const i of [1, 2]) {
      if (values[i].constructor !== CSSStyleValue || String(values[i]) !== css[i])
        return name + ' layer ' + i + ': ' + values[i] + ' vs ' + css[i];
    }
  }
  return 'ok';
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_style_map_keeps_custom_property_text_whole() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-custom-values.test/",
        "<!doctype html><body style='--name: block; --list: one, two; --amount: 25%; --empty: ;'>",
    );
    let result = vm.eval(r#"
        const map = document.body.computedStyleMap();
        const list = map.getAll('--list');
        const amount = map.get('--amount');
        JSON.stringify([map.get('--name') instanceof CSSUnparsedValue, list.length, String(list[0]),
                        amount instanceof CSSUnparsedValue, amount[0], map.has('--empty'), String(map.get('--empty')),
                        map.has('--missing')])
    "#).unwrap();
    assert_eq!(result, r#"[true,1,"one, two",true,"25%",true,"",false]"#);
}

#[test]
fn computed_style_map_keeps_typed_siblings_of_opaque_values() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-mixed-values.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
(() => {
  const el = document.body;
  const map = el.computedStyleMap();
  el.style.backgroundPositionX = '123.45678px, calc(50% + 2px), 25%, calc(75% - 1px)';
  const positions = map.getAll('background-position-x');
  if (positions.length !== 4) return 'positions: ' + positions;
  if (positions[0].value !== Math.fround(123.45678) || positions[0].unit !== 'px')
    return 'lost precision: ' + positions[0].value;
  if (positions[2].value !== 25 || positions[2].unit !== 'percent') return 'percentage';
  for (const i of [1, 3]) {
    if (!(positions[i] instanceof CSSMathSum)) return 'expression ' + i;
  }
  el.style.backgroundImage = 'url("data:,a,b"), none';
  const images = map.getAll('background-image');
  if (images.length !== 2 || images[0].constructor !== CSSImageValue ||
      String(images[0]) !== 'url("data:,a,b")' || images[1].value !== 'none') return 'images: ' + images;
  return positions.join(', ');
})()
"#).unwrap();
    assert_eq!(result, "123.457px, calc(50% + 2px), 25%, calc(75% - 1px)");
}

#[test]
fn computed_style_map_keeps_transforms_in_computed_form() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-computed-transform.test/",
        "<!doctype html><div id=target style='transform:translateX(12px)'></div>",
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let result = vm.eval(r#"
        const value = target.computedStyleMap().get('transform');
        JSON.stringify([value instanceof CSSTransformValue, String(value), getComputedStyle(target).transform])
    "#).unwrap();
    assert_eq!(
        result,
        r#"[true,"translate(12px, 0px)","matrix(1, 0, 0, 1, 12, 0)"]"#
    );
}

#[test]
fn computed_style_map_preserves_computed_width_before_layout_resolution() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-resolved.test/",
        "<!doctype html><div style='width:800px'><div id=target style='width:50%'></div></div>",
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let result = vm
        .eval(
            r#"
        const map = target.computedStyleMap();
        const css = getComputedStyle(target);
        const percent = map.get('width');
        const used = css.width;
        target.style.width = 'calc(50% + 2px)';
        const calc = map.get('width');
        JSON.stringify([percent.unit, percent.value, used, calc instanceof CSSMathSum,
                        String(calc), css.width])
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"["percent",50,"400px",true,"calc(50% + 2px)","402px"]"#
    );
}

#[test]
fn computed_style_map_keeps_unrounded_numbers_and_logical_computed_sizes() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-numbers.test/",
        "<!doctype html><body><div id=target></div>",
    );
    let result = vm.eval(r#"
(() => {
  target.style.cssText = 'writing-mode: vertical-rl; width: 50%; height: 25%; ' +
    'margin-top: 123.45678px; opacity: 0.12345678; line-height: 1.2345678';
  const map = target.computedStyleMap();
  for (const [name, expected, unit] of [
    ['inline-size', 25, 'percent'], ['block-size', 50, 'percent'],
    ['margin-top', 123.45678, 'px'], ['opacity', 0.12345678, 'number'],
    ['line-height', 1.2345678, 'number'],
  ]) {
    const value = map.get(name);
    if (!(value instanceof CSSUnitValue) || value.unit !== unit || value.value !== Math.fround(expected))
      return name + ': ' + value.value + ' ' + value.unit;
  }
  return String(map.get('margin-top'));
})()
"#).unwrap();
    assert_eq!(result, "123.457px");
}

#[test]
fn background_size_with_automatic_second_axis_exposes_the_first_typed_component() {
    let mut vm = new_parsed_test_vm(
        "https://background-size-single-axis.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.body;
  const m=el.computedStyleMap();
  for (const [raw,n,unit] of [['28px',28,'px'],['25% auto',25,'percent']]) {
    el.style.backgroundSize=raw;
    const v=m.get('background-size');
    if (!(v instanceof CSSUnitValue) || v.unit!==unit || v.value!==n) return raw;
  }
  for (const raw of ['auto 15px','12px 17px']) {
    el.style.backgroundSize=raw;
    if (String(m.get('background-size'))!==raw) return raw;
  }
  el.style.backgroundSize='cover';
  if (m.get('background-size').value!=='cover') return 'cover';
  return 'ok';
})()
"##,
        )
        .expect("reify background sizes with an automatic second axis");
    assert_eq!(result, "ok");
}

#[test]
fn computed_margin_recompresses_after_a_single_longhand_changes() {
    let mut vm = new_parsed_test_vm(
        "https://computed-margin-recompression.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  const map = el.computedStyleMap();
  el.style.fontSize = '20px';
  el.style.margin = '1em 2em';
  const saved = map.get('margin');
  const before = String(saved);
  el.style.marginLeft = '10px';
  return [before, String(map.get('margin')), String(saved),
          saved instanceof CSSStyleValue, map.getAll('margin').length].join('|');
})()
"#,
        )
        .expect("recompress a computed margin after a longhand changes");
    assert_eq!(result, "20px 40px|20px 40px 20px 10px|20px 40px|true|1");
}

#[test]
fn computed_white_space_resolves_inherited_custom_property_changes() {
    let mut vm = new_storage_test_vm("https://custom-property-white-space.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || html.appendChild(document.createElement('head'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const style = document.createElement('style');
  style.textContent = '.inner { white-space: var(--x); }';
  head.appendChild(style);
  body.innerHTML = '<div id="outer"><div id="inbetween"><div id="inner" class="inner"></div></div></div>';
  const outer = document.getElementById('outer');
  const inbetween = document.getElementById('inbetween');
  const inner = document.getElementById('inner');

  outer.style.cssText = '--x: pre';
  const inherited = getComputedStyle(inner).whiteSpace;
  inbetween.style.cssText = '--x: pre-wrap';
  const overridden = getComputedStyle(inner).whiteSpace;
  inbetween.style.cssText = '';
  outer.style.cssText = '--x: nowrap';
  const changed = getComputedStyle(inner).whiteSpace;
  return `${inherited}|${overridden}|${changed}`;
})()
"#,
        )
        .expect("white-space should resolve inherited custom property changes");

    assert_eq!(result, "pre|pre-wrap|nowrap");
}

#[test]
fn child_frame_computed_style_wrapper_reuses_target_context_between_property_reads() {
    let mut vm = new_storage_test_vm("https://child-computed-style-retention.test/");
    let document = vm.document_handle_for_test();

    let setup = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(0, 128, 0); background-color: rgb(1, 2, 3); }</style><body>text</body>');
  childDocument.close();
  globalThis.__childFrameComputedStyle = frame.contentWindow.getComputedStyle(childDocument.body);
  return globalThis.__childFrameComputedStyle.color;
})()
"#,
        )
        .expect("child frame computed style setup should evaluate");

    assert_eq!(setup, "rgb(0, 128, 0)");
    let generation_after_setup = vm.computed_style_cache_generation_for_document_for_test(document);

    let result = vm
        .eval(
            r#"
(() => {
  const style = globalThis.__childFrameComputedStyle;
  return [
    style.getPropertyValue('color'),
    style.getPropertyValue('background-color'),
    style.getPropertyValue('display')
  ].join('|');
})()
"#,
        )
        .expect("child frame computed style property reads should evaluate");
    let generation_after_reads = vm.computed_style_cache_generation_for_document_for_test(document);

    assert_eq!(result, "rgb(0, 128, 0)|rgb(1, 2, 3)|block");
    assert_eq!(generation_after_reads, generation_after_setup);
}

#[test]
fn child_frame_held_computed_style_tracks_iframe_render_state_changes() {
    let mut vm = new_storage_test_vm("https://child-computed-style-visibility.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(0, 128, 0); }</style><body>text</body>');
  childDocument.close();
  const style = frame.contentWindow.getComputedStyle(childDocument.body);
  const visible = `${style.length > 0}:${style.color}`;
  frame.style.display = 'none';
  const hidden = `${style.length}:${style.color}`;
  frame.style.display = 'block';
  const shown = `${style.length > 0}:${style.color}`;
  return `${visible}|${hidden}|${shown}`;
})()
"#,
        )
        .expect("held child frame computed style should track iframe render state");

    assert_eq!(result, "true:rgb(0, 128, 0)|0:|true:rgb(0, 128, 0)");
}

#[test]
fn child_frame_held_computed_style_tracks_iframe_viewport_changes() {
    let mut vm = new_storage_test_vm("https://child-computed-style-viewport.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.style.width = '100px';
  (document.body || document.documentElement || document).appendChild(frame);
  const childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(255, 0, 0); } @media all and (min-width: 150px) { body { color: rgb(0, 128, 0); } }</style><body>text</body>');
  childDocument.close();
  const style = frame.contentWindow.getComputedStyle(childDocument.body);
  const before = style.color;
  frame.style.width = '200px';
  const after = style.color;
  return `${before}|${after}`;
})()
"#,
        )
        .expect("held child frame computed style should track iframe viewport changes");

    assert_eq!(result, "rgb(255, 0, 0)|rgb(0, 128, 0)");
}

#[test]
fn removed_iframe_clears_child_document_computed_style_cache() {
    let mut vm = new_storage_test_vm("https://child-computed-style-removal.test/");
    let document = vm.document_handle_for_test();

    let initial = vm
        .eval(
            r#"
(() => {
  const body = document.body || document.documentElement || document;
  globalThis.__styleCacheFrame = document.createElement('iframe');
  globalThis.__styleCacheFrame.id = 'style-cache-reattach-frame';
  body.appendChild(globalThis.__styleCacheFrame);
  const childDocument = globalThis.__styleCacheFrame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(0, 128, 0); }</style><body>text</body>');
  childDocument.close();
  return globalThis.__styleCacheFrame.contentWindow.getComputedStyle(childDocument.body).color;
})()
"#,
        )
        .expect("child frame computed style setup should evaluate");

    assert_eq!(initial, "rgb(0, 128, 0)");
    let retired_child_document =
        child_document_handle_for_frame_id(&vm, "style-cache-reattach-frame");
    assert!(vm.document_style_world_is_active_for_test(retired_child_document));
    assert!(vm.computed_style_cache_entry_count_for_document_for_test(document) > 0);

    let removed = vm
        .eval(
            r#"
(() => {
  globalThis.__styleCacheFrame.remove();
  return String(globalThis.__styleCacheFrame.contentWindow === null);
})()
"#,
        )
        .expect("child frame removal should evaluate");

    assert_eq!(removed, "true");
    assert!(!vm.document_style_world_is_active_for_test(retired_child_document));
    assert_eq!(
        vm.computed_style_cache_entry_count_for_document_for_test(document),
        0
    );

    let reattached = vm
        .eval(
            r#"
(() => {
  (document.body || document.documentElement || document).appendChild(globalThis.__styleCacheFrame);
  const childDocument = globalThis.__styleCacheFrame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(1, 2, 3); }</style><body>text</body>');
  childDocument.close();
  const color = globalThis.__styleCacheFrame.contentWindow.getComputedStyle(childDocument.body).color;
  delete globalThis.__styleCacheFrame;
  return color;
})()
"#,
        )
        .expect("reattached child frame computed style should evaluate");

    assert_eq!(reattached, "rgb(1, 2, 3)");
    let child_document = child_document_handle_for_frame_id(&vm, "style-cache-reattach-frame");
    assert!(computed_style_cache_entry_count_for_document(&vm, child_document) > 0);
}

#[test]
fn held_child_frame_computed_style_is_empty_after_iframe_removal() {
    let mut vm = new_storage_test_vm("https://held-child-computed-style-removal.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const body = document.body || document.documentElement || document;
  const frame = document.createElement('iframe');
  body.appendChild(frame);
  let childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(0, 128, 0); }</style><body>text</body>');
  childDocument.close();

  const held = frame.contentWindow.getComputedStyle(childDocument.body);
  const before = `${held.length > 0}:${held.color}`;
  frame.remove();
  const removed = `${held.length}:${held.color}`;

  body.appendChild(frame);
  childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>body { color: rgb(1, 2, 3); }</style><body>next</body>');
  childDocument.close();
  const oldHeld = `${held.length}:${held.color}`;
  const fresh = frame.contentWindow.getComputedStyle(childDocument.body).color;
  return `${before}|${removed}|${oldHeld}|${fresh}`;
})()
"#,
        )
        .expect("held child frame computed style removal should evaluate");

    assert_eq!(result, "true:rgb(0, 128, 0)|0:|0:|rgb(1, 2, 3)");
}

#[test]
fn held_child_frame_computed_style_is_empty_after_srcdoc_navigation() {
    let mut vm = new_storage_test_vm("https://held-child-computed-style-srcdoc.test/");
    let document = vm.document_handle_for_test();

    vm.eval(
        r#"
(() => {
  const body = document.body || document.documentElement || document;
  const frame = document.createElement('iframe');
  frame.id = 'held-srcdoc-frame';
  frame.srcdoc = '<style>body { color: rgb(0, 128, 0); }</style><body>first</body>';
  body.appendChild(frame);
})()
"#,
    )
    .expect("first child srcdoc navigation should queue");
    assert!(
        vm.run_next_child_navigation_commit_body_for_test()
            .expect("typed child navigation-commit body should succeed")
            .is_some(),
        "the first srcdoc Document must commit on its own owner turn"
    );

    let before_replacement = vm
        .eval(
            r#"
(() => {
  const frame = document.getElementById('held-srcdoc-frame');
  const firstDocument = frame.contentDocument;
  const held = frame.contentWindow.getComputedStyle(firstDocument.body);
  globalThis.__heldSrcdocFirstDocument = firstDocument;
  globalThis.__heldSrcdocComputedStyle = held;
  const before = `${held.length > 0}:${held.color}`;

  let symbolError = 'none';
  try {
    frame.srcdoc = Symbol('srcdoc');
  } catch (error) {
    symbolError = error.name;
  }
  const afterFailedSrcdoc =
    `${symbolError}:${held.length > 0}:${held.color}:${frame.contentDocument === firstDocument}`;

  let srcSymbolError = 'none';
  try {
    frame.src = Symbol('src');
  } catch (error) {
    srcSymbolError = error.name;
  }
  const afterFailedSrc =
    `${srcSymbolError}:${held.length > 0}:${held.color}:${frame.contentDocument === firstDocument}`;

  frame.srcdoc = '<style>body { color: rgb(1, 2, 3); }</style><body>second</body>';
  return `${before}|${afterFailedSrcdoc}|${afterFailedSrc}`;
})()
"#,
        )
        .expect("held child frame pre-replacement state should evaluate");
    assert!(
        vm.run_next_child_navigation_commit_body_for_test()
            .expect("typed child navigation-commit body should succeed")
            .is_some(),
        "the replacement srcdoc Document must commit on a later owner turn"
    );
    let after_replacement = vm
        .eval(
            r#"
(() => {
  const frame = document.getElementById('held-srcdoc-frame');
  const held = globalThis.__heldSrcdocComputedStyle;
  const firstDocument = globalThis.__heldSrcdocFirstDocument;
  const oldHeld = `${held.length}:${held.color}`;
  const secondDocument = frame.contentDocument;
  const fresh = frame.contentWindow.getComputedStyle(secondDocument.body).color;
  return `${oldHeld}|${fresh}|${firstDocument === secondDocument}`;
})()
"#,
        )
        .expect("held child frame post-replacement state should evaluate");

    assert_eq!(
        format!("{before_replacement}|{after_replacement}"),
        "true:rgb(0, 128, 0)|TypeError:true:rgb(0, 128, 0):true|TypeError:true:rgb(0, 128, 0):true|0:|rgb(1, 2, 3)|false"
    );
    assert_eq!(
        vm.computed_style_cache_entry_count_for_document_for_test(document),
        1
    );
}

#[test]
fn repeated_iframe_navigation_retires_each_previous_document_style_world() {
    let mut vm = new_storage_test_vm("https://child-style-world-retirement.test/");
    let main_document = vm.document_handle_for_test();

    vm.eval(
        r#"
(() => {
  const frame = document.createElement('iframe');
  frame.id = 'style-world-churn-frame';
  frame.srcdoc = '<style>body { color: rgb(0, 128, 0); }</style><body data-generation="0">first</body>';
  (document.body || document.documentElement || document).appendChild(frame);
  getComputedStyle(document.documentElement).display;
})()
"#,
    )
    .expect("initial child style-world navigation should queue");
    assert!(
        vm.run_next_child_navigation_commit_body_for_test()
            .expect("initial child navigation-commit body should succeed")
            .is_some()
    );
    assert_eq!(
        vm.eval(
            r#"
(() => {
  const frame = document.getElementById('style-world-churn-frame');
  globalThis.__heldChurnStyle = frame.contentWindow.getComputedStyle(frame.contentDocument.body);
  return globalThis.__heldChurnStyle.color;
})()
"#,
        )
        .expect("initial child style should compute"),
        "rgb(0, 128, 0)"
    );

    let mut previous_document = child_document_handle_for_frame_id(&vm, "style-world-churn-frame");
    assert!(vm.document_style_world_is_active_for_test(main_document));
    assert!(vm.document_style_world_is_active_for_test(previous_document));
    let steady_active_worlds = vm.active_document_style_world_count_for_test();
    assert_eq!(steady_active_worlds, 2);

    for generation in 1..=8 {
        let navigation = format!(
            r#"
(() => {{
  const frame = document.getElementById('style-world-churn-frame');
  globalThis.__heldChurnStyle = frame.contentWindow.getComputedStyle(frame.contentDocument.body);
  globalThis.__heldChurnInlineStyle = frame.contentDocument.createElement('div').style;
  globalThis.__heldChurnInlineStyle.width = '17px';
  frame.srcdoc = '<body data-generation="{generation}">next</body>';
}})()
"#
        );
        vm.eval(&navigation)
            .expect("replacement child style-world navigation should queue");
        assert!(
            vm.run_next_child_navigation_commit_body_for_test()
                .expect("replacement child navigation-commit body should succeed")
                .is_some()
        );

        let current_document = child_document_handle_for_frame_id(&vm, "style-world-churn-frame");
        assert_ne!(current_document, previous_document);
        assert!(
            !vm.document_style_world_is_active_for_test(previous_document),
            "the previous child Document must leave the active style-world map at commit"
        );
        assert_eq!(
            vm.eval(
                r#"
(() => {
  const frame = document.getElementById('style-world-churn-frame');
  const held = globalThis.__heldChurnStyle;
  const stale = `${held.length}:${held.color}`;
  const inline = globalThis.__heldChurnInlineStyle;
  const fresh = frame.contentWindow.getComputedStyle(frame.contentDocument.body).display;
  return `${stale}|${inline.cssText}|${fresh}|${frame.contentDocument.body.dataset.generation}`;
})()
"#,
            )
            .expect("stale and current child styles should remain distinguishable"),
            format!("0:|width: 17px;|block|{generation}")
        );
        assert!(
            !vm.document_style_world_is_active_for_test(previous_document),
            "reading a held stale declaration must not recreate its retired style world"
        );
        assert!(vm.document_style_world_is_active_for_test(current_document));
        assert_eq!(
            vm.active_document_style_world_count_for_test(),
            steady_active_worlds,
            "iframe navigation churn must keep heavyweight style worlds bounded"
        );
        previous_document = current_document;
    }
}

#[test]
fn computed_style_custom_property_names_use_iframe_viewport() {
    let mut vm = new_storage_test_vm("https://child-custom-property-names.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.style.width = '100px';
  (document.body || document.documentElement || document).appendChild(frame);
  const childDocument = frame.contentWindow.document;
  childDocument.open();
  childDocument.write('<style>@media all and (min-width: 150px) { body { --wide-name: yes; } }</style><body>text</body>');
  childDocument.close();
  const hasName = () => {
    const style = getComputedStyle(childDocument.body);
    return Array.from({ length: style.length }, (_, index) => style.item(index)).includes('--wide-name');
  };
  const before = hasName();
  frame.style.width = '200px';
  const after = hasName();
  return `${before}|${after}`;
})()
"#,
        )
        .expect("computed custom property names should use iframe viewport");

    assert_eq!(result, "false|true");
}

#[test]
fn computed_font_family_preserves_list_boundaries_and_literal_generics() {
    let mut vm = new_storage_html_test_vm("https://computed-family-list.test/");
    let result = vm
        .eval(
            r##"(() => {
        const element = document.body.appendChild(document.createElement('span'));
        element.style.fontFamily = '"New Century Schoolbook", "serif", "x,y", "34J", "--custom", "Foo -1", "-Valid 日本語", monospace';
        return getComputedStyle(element).fontFamily;
    })()"##,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"New Century Schoolbook, "serif", "x,y", "34J", "--custom", "Foo -1", -Valid 日本語, monospace"#
    );
}

#[test]
fn computed_font_family_preserves_reserved_leading_identifiers() {
    let mut vm = new_storage_html_test_vm("https://computed-family-keywords.test/");
    let result = vm.eval(r##"
        (() => {
            const element = document.body.appendChild(document.createElement('span'));
            const style = getComputedStyle(element);
            for (const name of ['serif Display', 'Serif Text', 'sans-serif A', 'monospace Display', 'system-ui Display']) {
              element.style.fontFamily = "'" + name + "'";
              const expected = '"' + name + '"';
              if (style.fontFamily !== expected || style.getPropertyValue('font-family') !== expected) return name;
            }
            element.style.fontFamily = 'serif';
            if (style.fontFamily !== 'serif') return 'generic';
            element.style.fontFamily = '"Display"';
            return style.fontFamily === 'Display' ? 'ok' : 'identifier';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_css_percentages_expose_magnitudes_in_percent_units() {
    let mut vm = new_parsed_test_vm(
        "https://computed-percent-magnitude.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.createElement('div');
  document.body.append(el);
  const map=el.computedStyleMap();
  for (const n of [10,17,70,125,12.5]) {
    el.style.paddingLeft=n+'%';
    const value=map.get('padding-left');
    if (!(value instanceof CSSUnitValue) || value.unit!=='percent' || value.value!==n) return String(n);
    if (map.getAll('padding-left')[0].value!==n) return 'getAll';
  }
  return 'ok';
})()
"##,
        )
        .expect("preserve percentage magnitudes in computed unit values");
    assert_eq!(result, "ok");
}

#[test]
fn computed_font_family_serializes_css_fonts_generic_functions() {
    let mut vm = new_storage_test_vm("https://font-family-generic-functions.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  (document.body || document.documentElement || document).appendChild(target);
  const computed = (value) => {
    target.style.fontFamily = value;
    return getComputedStyle(target).fontFamily;
  };
  return [
    computed('generic(fangsong)'),
    computed('-webkit-generic(fangsong)'),
    computed('"Times New Roman"'),
    computed('"34J"')
  ].join('|');
})()
"#,
        )
        .expect("computed font-family serialization should evaluate");

    assert_eq!(
        result,
        r#"generic(fangsong)|-webkit-generic(fangsong)|Times New Roman|"34J""#
    );
}

#[test]
fn computed_width_preserves_values_without_used_width() {
    let mut vm = new_storage_test_vm("https://computed-width-no-used-value.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));
  body.innerHTML = `
    <div style="width: 200px">
      <span id="inline"></span>
      <div id="none" style="display:none"></div>
      <div id="contents" style="display:contents"></div>
    </div>`;
  return ['inline', 'none', 'contents'].map((id) => {
    const target = document.getElementById(id);
    target.style.minWidth = '10px';
    target.style.maxWidth = '50px';
    return ['10%', '1px', '60px'].map((width) => {
      target.style.width = width;
      return getComputedStyle(target).width;
    }).join('/');
  }).join('|');
})()
"#,
        )
        .expect("computed width should preserve values without a used width");

    assert_eq!(result, "10%/1px/60px|10%/1px/60px|10%/1px/60px");
}

#[test]
fn box_metrics_use_computed_display_and_real_used_sizes() {
    let mut vm = new_storage_test_vm("https://box-metrics-computed-style.test/");

    vm.eval(
        r#"
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || html.appendChild(document.createElement('head'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const style = document.createElement('style');
  style.textContent = `
    .test div { width: 50px; height: 30px; }
    #hidden:lang(xx) { display: none; }
    #matched[lang|='es'] { width: 80px; height: 40px; }
  `;
  head.appendChild(style);
  body.innerHTML = `
    <p id="hidden" lang="xx">hidden</p>
    <div class="test">
      <div id="matched" lang="es-MX"></div>
      <div id="unmatched" lang="mx-es"></div>
    </div>
  `;
  const hidden = document.getElementById('hidden');
  const matched = document.getElementById('matched');
  const unmatched = document.getElementById('unmatched');
"#,
    )
    .expect("prepare geometry fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"[
    getComputedStyle(hidden).display,
    hidden.offsetWidth,
    hidden.offsetHeight,
    hidden.getClientRects().length,
    getComputedStyle(matched).width,
    matched.offsetWidth,
    getComputedStyle(matched).height,
    matched.offsetHeight,
    matched.getBoundingClientRect().width,
    matched.getBoundingClientRect().height,
    matched.getClientRects().length,
    getComputedStyle(unmatched).width,
    unmatched.offsetWidth,
    getComputedStyle(unmatched).height,
    unmatched.offsetHeight,
    unmatched.getBoundingClientRect().width
  ].join('|')"#,
        )
        .expect("box metrics should consume simple computed style facts");

    assert_eq!(
        result,
        "none|0|0|0|80px|80|40px|40|80|40|1|50px|50|30px|30|50"
    );
}

#[test]
fn box_metric_reads_published_nested_geometry_without_updating_styles() {
    let mut vm = new_storage_test_vm("https://box-metric-style-snapshot.test/");

    vm.eval(
        r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || html.appendChild(document.createElement('head'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const style = document.createElement('style');
  style.textContent = '#outer { width: 200px; } #target { width: 50%; }';
  head.appendChild(style);
  const outer = document.createElement('div');
  outer.id = 'outer';
  let parent = outer;
  for (let index = 0; index < 64; index++) {
    const layer = document.createElement('div');
    parent.appendChild(layer);
    parent = layer;
  }
  const target = document.createElement('div');
  target.id = 'target';
  parent.appendChild(target);
  body.appendChild(outer);
  return 'ready';
})()
"#,
    )
    .expect("nested box-metric fixture should initialize");
    publish_layout_for_test(&mut vm);
    let update_materializations_before = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test();

    let result = vm
        .eval("String(document.getElementById('target').offsetWidth)")
        .expect("box metric should resolve a nested percentage width");

    assert_eq!(result, "100");
    let update_materializations = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test()
        .saturating_sub(update_materializations_before);
    assert_eq!(
        update_materializations, 0,
        "a geometry read must not materialize a style-world update"
    );
}

#[test]
fn unrelated_inline_property_read_skips_logical_inset_direction_resolution() {
    let mut vm = new_storage_test_vm("https://inline-logical-inset-gate.test/");

    vm.eval(
        r#"
const html = document.documentElement || document.appendChild(document.createElement('html'));
const body = document.body || html.appendChild(document.createElement('body'));
const target = document.createElement('div');
target.id = 'target';
target.style.color = 'red';
body.appendChild(target);
"#,
    )
    .expect("inline-style fixture should initialize");
    let update_materializations_before = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test();

    let result = vm
        .eval("document.getElementById('target').style.fontSize")
        .expect("missing inline font-size should remain readable");

    assert_eq!(result, "");
    let update_materializations = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test()
        .saturating_sub(update_materializations_before);
    assert_eq!(
        update_materializations, 0,
        "a non-logical inline property must not resolve writing mode or direction"
    );
}

#[test]
fn box_metrics_round_fractional_computed_px_values() {
    let mut vm = new_storage_test_vm("https://box-metrics-fractional-style.test/");

    vm.eval(
        r#"
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || html.appendChild(document.createElement('head'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const style = document.createElement('style');
  style.textContent = `
    #fractional { width: 79.6px; height: 30.6px; }
  `;
  head.appendChild(style);
  body.innerHTML = `<div id="fractional"></div>`;
  const fractional = document.getElementById('fractional');
"#,
    )
    .expect("prepare geometry fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"[
    fractional.offsetWidth,
    fractional.clientWidth,
    fractional.scrollWidth,
    fractional.offsetHeight,
    fractional.clientHeight,
    fractional.scrollHeight,
    fractional.getBoundingClientRect().width,
    fractional.getBoundingClientRect().height
  ].join('|')"#,
        )
        .expect("box metrics should round fractional computed px values");

    assert_eq!(result, "80|80|80|31|31|31|79.59375|30.59375");
}

#[test]
fn layout_resolves_a_deep_percentage_width_chain_to_zero() {
    let mut vm = new_storage_test_vm("https://mock-geometry-inline-width-chain.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));
  body.innerHTML = '';
  let parent = body;
  for (let i = 0; i < 40; i++) {
    const next = document.createElement('div');
    next.style.width = '50%';
    parent.appendChild(next);
    parent = next;
  }
  return String(parent.offsetWidth);
})()
"#,
        )
        .expect("layout inline percentage width probe should evaluate");

    assert_eq!(result, "0");
}

#[test]
fn document_open_replacement_clears_inline_style_state() {
    let mut vm = new_storage_test_vm("https://document-open-style-state.test/");

    vm.eval("const fixtureRoot = document.documentElement || document.appendChild(document.createElement('html')); const fixtureBody = document.body || fixtureRoot.appendChild(document.createElement('body')); fixtureBody.innerHTML = '<div id=before style=display:block>before</div>'").expect("prepare replacement fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));

  const before = document.getElementById('before');
  before.style.display = 'block';
  const beforeStyle = before.style;
  const beforeComputed = getComputedStyle(before);
  const warmed = `${getComputedStyle(before).display}:${before.getClientRects().length}`;
  document.open();
  document.write("<!doctype html><html><body><div id='after' style='display:none'>after</div></body></html>");
  document.close();
  const after = document.getElementById('after');
  const afterStyle = after.style;
  const afterComputed = getComputedStyle(after);
  return `${warmed}|${before === after}:${beforeStyle === afterStyle}:${beforeComputed === afterComputed}|${afterStyle.display}:${afterComputed.display}:${after.getClientRects().length}:${after.offsetWidth}`;
})()
"#,
        )
        .expect("document replacement inline style state should evaluate");

    assert_eq!(result, "block:1|false:false:false|none:none:0:0");
}

#[test]
fn isolated_document_open_replacement_clears_inline_style_state() {
    let mut vm = new_storage_test_vm("https://isolated-document-open-style-state.test/");
    let context_id = vm
        .create_isolated_world("playwright-utility-replacement", false)
        .expect("isolated world should be created");

    vm.eval("const fixtureRoot = document.documentElement || document.appendChild(document.createElement('html')); const fixtureBody = document.body || fixtureRoot.appendChild(document.createElement('body')); fixtureBody.innerHTML = '<div id=before style=display:block>before</div>'").expect("prepare replacement fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval_in_isolated_context(
            context_id,
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));

  const before = document.getElementById('before');
  before.style.display = 'block';
  const beforeStyle = before.style;
  const beforeComputed = getComputedStyle(before);
  const warmed = `${beforeComputed.display}:${before.getClientRects().length}`;
  document.open();
  console.debug('--moli-set-content--');
  document.write("<!doctype html><html><body><div id='after' style='display:none'>after</div></body></html>");
  document.close();
  const after = document.getElementById('after');
  const afterStyle = after.style;
  const afterComputed = getComputedStyle(after);
  return `${warmed}|${before === after}:${beforeStyle === afterStyle}:${beforeComputed === afterComputed}|${afterStyle.display}:${afterComputed.display}:${after.getClientRects().length}:${after.offsetWidth}`;
})()
"#,
        )
        .expect("isolated document replacement inline style state should evaluate");

    assert_eq!(result, "block:1|false:false:false|none:none:0:0");
}

#[tokio::test]
async fn document_open_replacement_clears_timer_mutated_inline_style_state() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_test_vm("https://document-open-timer-style-state.test/");

    vm.exec(
        r#"
const html = document.documentElement || document.appendChild(document.createElement('html'));
const body = document.body || html.appendChild(document.createElement('body'));
body.innerHTML = "<div id='before' style='display:none'>before</div>";
setTimeout(() => { document.getElementById('before').style.display = 'block'; }, 0);
"#,
        None,
    )
    .expect("initial document replacement should run");

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("timer style mutation should drain");

    publish_layout_for_test(&mut vm);
    let warmed = vm
        .eval(
            r#"
(() => {
  const before = document.getElementById('before');
  return `${before.style.display}:${getComputedStyle(before).display}:${before.getClientRects().length}`;
})()
"#,
        )
        .expect("timer-mutated style should be observable");
    assert_eq!(warmed, "block:block:1");

    let result = vm
        .eval(
            r#"
(() => {
  document.open();
  document.write("<!doctype html><html><body><div id='after' style='display:none'>after</div></body></html>");
  document.close();
  const after = document.getElementById('after');
  return `${after.getAttribute('style')}:${after.style.display}:${getComputedStyle(after).display}:${after.getClientRects().length}:${after.offsetWidth}`;
})()
"#,
        )
        .expect("replacement after timer style mutation should evaluate");

    assert_eq!(result, "display:none:none:none:0:0");
}

#[test]
fn computed_display_allows_css_to_override_hidden_attribute() {
    let mut vm = new_storage_test_vm("https://hidden-computed-display.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement('div');
  host.id = 'host';
  host.hidden = true;
  host.style.display = 'block';
  const child = document.createElement('span');
  child.id = 'child';
  host.appendChild(child);
  (document.body || document.documentElement || document).appendChild(host);
  return [
    host.hidden,
    getComputedStyle(host).display,
    getComputedStyle(child).display
  ].join('|');
})()
"#,
        )
        .expect("hidden attribute should influence computed display");

    assert_eq!(result, "true|block|inline");
}

#[test]
fn hidden_presentation_hint_updates_through_cssom_and_shadow_scopes() {
    let mut vm = new_storage_test_vm("https://hidden-cascade.test/");
    let result = vm.eval(r#"
(() => {
  document.open();
  document.write('<!doctype html><html><head></head><body></body></html>');
  document.close();
  const host = document.createElement('div');
  document.body.appendChild(host);
  const values = [];
  const read = () => values.push(getComputedStyle(host).display);
  host.hidden = true;
  read();
  host.style.display = 'block';
  read();
  host.style.removeProperty('display');
  read();
  const sheet = document.createElement('style');
  sheet.textContent = 'div[hidden] { display: flex }';
  document.head.appendChild(sheet);
  read();
  sheet.sheet.cssRules[0].style.display = 'grid';
  read();
  sheet.remove();
  read();
  host.removeAttribute('hidden');
  read();
  const root = host.attachShadow({mode: 'closed'});
  root.innerHTML = '<style>:host([hidden]) { display: block }</style><button hidden>Hidden</button>';
  host.hidden = true;
  read();
  values.push(getComputedStyle(root.querySelector('button')).display);
  return values.join('|');
})()
"#).expect("hidden hints must participate in the live cascade");
    assert_eq!(result, "none|block|none|flex|grid|none|block|block|none");
}

#[test]
fn computed_style_distinguishes_hidden_and_until_found_states() {
    let mut vm = new_storage_test_vm("https://hidden-until-found-computed-style.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  (document.body || document.documentElement || document).appendChild(target);
  const read = () => [
    getComputedStyle(target).display,
    getComputedStyle(target).contentVisibility
  ].join(':');
  const values = [read()];
  for (const value of ['', 'asdf', 'until-found', 'UNTIL-FOUND', 'UnTiL-FoUnD', '0']) {
    target.setAttribute('hidden', value);
    values.push(read());
  }
  target.setAttribute('hidden', 'until-found');
  target.style.contentVisibility = 'visible';
  values.push(`${target.style.contentVisibility}/${read()}`);
  target.style.removeProperty('content-visibility');
  values.push(read());
  target.removeAttribute('hidden');
  target.style.contentVisibility = 'hidden';
  values.push(`${target.style.contentVisibility}/${read()}`);
  target.style.contentVisibility = 'bogus';
  values.push(`${target.style.contentVisibility}/${read()}`);
  return values.join('|');
})()
"#,
        )
        .expect("hidden presentation states should affect computed style");

    assert_eq!(
        result,
        "block:visible|none:visible|none:visible|block:hidden|block:hidden|block:hidden|none:visible|visible/block:visible|block:hidden|hidden/block:hidden|hidden/block:hidden"
    );
}

#[test]
fn hidden_presentation_hints_only_apply_to_html_elements() {
    let mut vm = new_parsed_test_vm(
        "https://hidden-namespace.test/",
        "<!doctype html><body></body>",
    );
    let result = vm.eval(r#"
      ['http://www.w3.org/2000/svg', 'http://www.w3.org/1998/Math/MathML'].map(namespace => {
        const element = document.createElementNS(namespace, namespace.endsWith('svg') ? 'g' : 'mrow');
        document.body.append(element);
        const before = getComputedStyle(element).display;
        element.setAttribute('hidden', '');
        return before === getComputedStyle(element).display;
      }).join('|')
    "#).expect("foreign hidden attributes must not become HTML hints");
    assert_eq!(result, "true|true");
}

#[test]
fn detached_nested_iframe_window_get_computed_style_uses_iframe_width() {
    let mut vm = new_storage_test_vm("https://nested-computed-width.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const appendTarget = document.body || document.documentElement || document;
  const outer = document.createElement('iframe');
  outer.setAttribute('width', '100');
  appendTarget.appendChild(outer);
  const outerDocument = outer.contentWindow.document;
  outerDocument.open();
  outerDocument.write('<body style="margin:0"><iframe id="inner" style="width:100%"></iframe>');
  outerDocument.close();
  const innerWindow = outerDocument.querySelector('#inner').contentWindow;
  const innerDocument = innerWindow.document;
  innerDocument.open();
  innerDocument.write('<body style="margin:0"><div style="width:100%"></div>');
  innerDocument.close();
  const target = innerDocument.querySelector('div');
  const descriptor = Object.getOwnPropertyDescriptor(innerWindow, 'getComputedStyle');
  const value = descriptor && descriptor.value;
  const shape = [
    typeof value,
    value && value.name,
    value && value.length,
    descriptor && descriptor.enumerable,
    descriptor && descriptor.configurable,
    descriptor && descriptor.writable,
    /\[native code\]/.test(String(value))
  ].join(':');
  const before = innerWindow.getComputedStyle(target).width;
  outer.setAttribute('width', '200');
  const after = innerWindow.getComputedStyle(target).width;
  return `${before}|${after}|${shape}`;
})()
"#,
        )
        .expect("nested detached iframe window should expose getComputedStyle");

    assert_eq!(
        result,
        "100px|200px|function:getComputedStyle:1:true:true:true:true"
    );
}

#[test]
fn computed_style_map_preserves_whole_compound_lists_and_keyword_alternatives() {
    let mut vm = new_parsed_test_vm(
        "https://style-map-compound-list-values.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.createElement('div');
  document.body.append(el);
  const map=el.computedStyleMap();
  for (const [name,raw] of [['font-family','Foo'],['font-family','foo, bar, serif'],
      ['text-shadow','1px 2px red, 3px 4px blue'],['box-shadow','1px 2px, 2px 3px'],
      ['cursor','url("data:,a"), pointer'],['will-change','opacity, top'],
      ['stroke-dasharray','10, 20'],['will-change','opacity'],
      ['transition-property','opacity, color']]) {
    el.style.setProperty(name,raw);
    const values=map.getAll(name);
    if (values.length!==1 || values[0].constructor!==CSSStyleValue) return 'type '+name;
    if (String(values[0])!==getComputedStyle(el).getPropertyValue(name) || String(map.get(name))!==String(values[0])) return name;
  }
  for (const [name,keyword] of [['box-shadow','none'],['text-shadow','none'],['cursor','pointer'],
      ['will-change','auto'],['stroke-dasharray','none'],['transition-property','opacity']]) {
    el.style.setProperty(name,keyword);
    const value = map.get(name);
    if (!(value instanceof CSSKeywordValue) || value.value !== keyword) return 'keyword '+name;
  }
  // CSS Typed OM stroke-dasharray.html requires a single SVG user
  // coordinate to compute to a length. Lists above must stay whole.
  el.style.setProperty('stroke-dasharray', '10');
  const dash = map.getAll('stroke-dasharray');
  if (dash.length !== 1 || !(dash[0] instanceof CSSUnitValue) ||
      dash[0].unit !== 'px' || dash[0].value !== 10 ||
      !map.get('stroke-dasharray').equals(dash[0]) ||
      String(dash[0]) !== getComputedStyle(el).getPropertyValue('stroke-dasharray')) return 'single dash';
  el.style.backgroundImage='none, none';
  if (map.getAll('background-image').length!==2) return 'layers';
  return 'ok';
})()
"##,
        )
        .expect("retain compound property values across comma separators");
    assert_eq!(result, "ok");
}

#[test]
fn computed_map_keeps_layered_shorthands_whole_and_expands_longhand_lists() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-layered-shorthands.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const el = document.body.appendChild(document.createElement('div'));
  el.style.cssText = 'background: url("data:,a"), url("data:,b") red; transition: opacity 1s, color 2s';
  const map = el.computedStyleMap();
  const style = getComputedStyle(el);
  return ['background', 'background-image', 'transition', 'transition-duration'].map(name => {
    const all = map.getAll(name);
    const first = String(map.get(name));
    return [all.length, first === String(all[0]), first === style.getPropertyValue(name)].join();
  }).join('|');
})()
"#,
        )
        .expect("keep layered shorthands intact in computed style maps");
    assert_eq!(result, "1,true,true|2,true,false|1,true,true|2,true,false");
}

#[test]
fn computed_style_map_keeps_returned_unit_values_as_snapshots() {
    let mut vm = new_parsed_test_vm(
        "https://computed-style-map-keeps-returned.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body.appendChild(document.createElement('section'));
  const child = parent.appendChild(document.createElement('span'));
  parent.style.fontSize = '12px';
  child.style.marginLeft = '2em';
  const map = child.computedStyleMap();
  const before = map.get('margin-left');
  parent.style.fontSize = '15px';
  const after = map.get('margin-left');
  return [map === child.computedStyleMap(), before.value, before.unit,
          after.value, after.unit, getComputedStyle(child).marginLeft].join('|');
})()
"#,
        )
        .expect("distinguish live style maps from returned unit values");
    assert_eq!(result, "true|24|px|30|px|30px");
}

#[test]
fn text_highlights_keep_distinct_live_styles_and_match_inactive_search_results() {
    let mut vm = new_storage_test_vm("https://text-highlights.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sheet = document.createElement('style');
  sheet.textContent = `
    #text::target-text { color: blue; }
    #text::search-text { color: lime; background-color: black; }
    #text::search-text:not(:current) { background-color: green; }
    #text::search-text:current { background-color: red; }
    #text::search-text:not(:current, :not(:current)) { color: red; }
  `;
  const target = document.createElement('div');
  target.id = 'text';
  target.textContent = 'Find me';
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));
  body.append(sheet, target);
  const fragment = getComputedStyle(target, '::target-text');
  const search = getComputedStyle(target, '::search-text');
  const result = [fragment.color, search.color, search.backgroundColor];
  sheet.sheet.cssRules[0].style.color = 'purple';
  sheet.sheet.cssRules[2].style.backgroundColor = 'yellow';
  result.push(fragment.color, search.color, search.backgroundColor);
  return result.join('|');
})()
"#,
        )
        .expect("computed text highlights should update after rule changes");

    assert_eq!(
        result,
        "rgb(0, 0, 255)|rgb(0, 255, 0)|rgb(0, 128, 0)|rgb(128, 0, 128)|rgb(0, 255, 0)|rgb(255, 255, 0)"
    );
}

#[test]
fn live_iframe_computed_style_keeps_pseudo_and_target_identity() {
    let mut vm = new_storage_test_vm("https://detached-iframe-computed-pseudo.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.setAttribute('width', '220');
  const frameMarkup = `
    <style>
      body { color: rgb(255, 0, 0); background-color: rgb(1, 2, 3); }
      body::before { content: "x"; color: rgb(0, 128, 0); }
      @media all and (min-width: 200px) {
        body::after { content: "y"; color: rgb(0, 0, 255); }
      }
    </style>
    <body>text</body>`;
  const frameRoot = document.documentElement || document.appendChild(document.createElement('html'));
  const frameParent = document.body || frameRoot.appendChild(document.createElement('body'));
  frameParent.appendChild(frame);
  const initialDocument = frame.contentDocument;
  initialDocument.open();
  initialDocument.write(frameMarkup);
  initialDocument.close();

  const childDocument = frame.contentDocument;
  const target = childDocument.body;
  const origin = frame.contentWindow.getComputedStyle(target);
  const before = frame.contentWindow.getComputedStyle(target, '::before');
  const after = frame.contentWindow.getComputedStyle(target, '::after');
  const highlight = frame.contentWindow.getComputedStyle(target, '::highlight(name)');
  const topOrigin = getComputedStyle(target);
  return [
    origin.color,
    origin.backgroundColor,
    before.color,
    after.color,
    highlight.length > 200,
    highlight.color,
    topOrigin.color === origin.color,
    origin.color,
    origin.backgroundColor,
    before.color,
    after.color,
    highlight.length > 200
  ].join('|');
})()
"#,
        )
        .expect("live iframe computed pseudo style should evaluate");

    assert_eq!(
        result,
        "rgb(255, 0, 0)|rgb(1, 2, 3)|rgb(0, 128, 0)|rgb(0, 0, 255)|true|rgb(255, 0, 0)|true|rgb(255, 0, 0)|rgb(1, 2, 3)|rgb(0, 128, 0)|rgb(0, 0, 255)|true"
    );
}

#[test]
fn held_live_iframe_computed_style_uses_target_owner_sources_after_adoption() {
    let mut vm = new_storage_test_vm("https://detached-iframe-held-owner-source.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || root.appendChild(document.createElement('head'));
  const body = document.body || root.appendChild(document.createElement('body'));

  CSS.registerProperty({
    name: '--held-length',
    syntax: '<length>',
    initialValue: '33px',
    inherits: false
  });
  const activeStyle = document.createElement('style');
  activeStyle.textContent = `
    #cross-doc-target {
      color: rgb(1, 2, 3);
      background-color: rgb(7, 8, 9);
      width: var(--held-length);
    }
  `;
  head.appendChild(activeStyle);

  const frame = document.createElement('iframe');
  const frameMarkup = `
    <style>
      #cross-doc-target {
        color: rgb(255, 0, 0);
        background-color: rgb(5, 6, 7);
        width: 77px;
      }
    </style>
    <body><div id="cross-doc-target">x</div></body>`;
  const frameRoot = document.documentElement || document.appendChild(document.createElement('html'));
  const frameParent = document.body || frameRoot.appendChild(document.createElement('body'));
  frameParent.appendChild(frame);
  const initialDocument = frame.contentDocument;
  initialDocument.open();
  initialDocument.write(frameMarkup);
  initialDocument.close();

  const childWindow = frame.contentWindow;
  const childDocument = frame.contentDocument;

  const target = childDocument.getElementById('cross-doc-target');
  const held = childWindow.getComputedStyle(target);
  const before = [held.color, held.backgroundColor, held.width].join(',');

  body.appendChild(target);
  const after = [
    target.ownerDocument === document,
    held.color,
    held.backgroundColor,
    held.width,
    getComputedStyle(target).color,
    getComputedStyle(target).width
  ].join(',');
  return `${before}|${after}`;
})()
"#,
        )
        .expect("held live iframe computed style should use target owner sources");

    assert_eq!(
        result,
        "rgb(255, 0, 0),rgb(5, 6, 7),77px|true,rgb(1, 2, 3),rgb(7, 8, 9),33px,rgb(1, 2, 3),33px"
    );
}

#[test]
fn held_live_iframe_custom_property_animation_uses_target_owner_registry_after_adoption() {
    let mut vm = new_storage_test_vm("https://detached-iframe-held-custom-animation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const head = document.head || root.appendChild(document.createElement('head'));
  const body = document.body || root.appendChild(document.createElement('body'));

  CSS.registerProperty({
    name: '--held-animated-length',
    syntax: '<length>',
    initialValue: '100px',
    inherits: false
  });
  const activeStyle = document.createElement('style');
  activeStyle.textContent = `
    @keyframes heldPulse {
      from { --held-animated-length: 10px; }
      to { --held-animated-length: 30px; }
    }
    #held-animation-target {
      --held-animated-length: 0px;
      animation: heldPulse 10s -5s linear paused;
    }
  `;
  head.appendChild(activeStyle);

  const frame = document.createElement('iframe');
  const frameMarkup = '<body><div id="held-animation-target">x</div></body>';
  const frameRoot = document.documentElement || document.appendChild(document.createElement('html'));
  const frameParent = document.body || frameRoot.appendChild(document.createElement('body'));
  frameParent.appendChild(frame);
  const initialDocument = frame.contentDocument;
  initialDocument.open();
  initialDocument.write(frameMarkup);
  initialDocument.close();

  const childWindow = frame.contentWindow;
  const childDocument = childWindow.document;

  const target = childDocument.getElementById('held-animation-target');
  const held = childWindow.getComputedStyle(target);

  body.appendChild(target);
  return [
    target.ownerDocument === document,
    held.getPropertyValue('--held-animated-length'),
    getComputedStyle(target).getPropertyValue('--held-animated-length')
  ].join('|');
})()
"#,
        )
        .expect("held live iframe custom property animation should use target owner registry");

    assert_eq!(result, "true|20px|20px");
}

#[test]
fn live_iframe_attribute_mutation_targets_computed_style_cache() {
    let mut vm = new_storage_test_vm("https://detached-iframe-attribute-style-cache.test/");

    let before = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.id = 'detached-attribute-style-frame';
  const frameMarkup = `
    <style>
      #detached-attribute-outside { color: rgb(1, 2, 3); }
      #detached-attribute-target { color: rgb(7, 8, 9); }
      #detached-attribute-target[data-state="active"] { color: rgb(4, 5, 6); }
    </style>
    <body>
      <section><div id="detached-attribute-outside">outside</div></section>
      <section><div id="detached-attribute-target">target</div></section>
    </body>`;
  const frameRoot = document.documentElement || document.appendChild(document.createElement('html'));
  const frameParent = document.body || frameRoot.appendChild(document.createElement('body'));
  frameParent.appendChild(frame);
  const initialDocument = frame.contentDocument;
  initialDocument.open();
  initialDocument.write(frameMarkup);
  initialDocument.close();

  const childDocument = frame.contentDocument;
  globalThis.__detachedAttributeStyleFrame = frame;
  globalThis.__detachedAttributeStyleOutside = childDocument.getElementById('detached-attribute-outside');
  globalThis.__detachedAttributeStyleTarget = childDocument.getElementById('detached-attribute-target');

  const outside = frame.contentWindow.getComputedStyle(globalThis.__detachedAttributeStyleOutside);
  const target = frame.contentWindow.getComputedStyle(globalThis.__detachedAttributeStyleTarget);
  globalThis.__detachedAttributeStyleComputed = target;
  return `${outside.color}|${target.color}`;
})()
"#,
        )
        .expect("live iframe attribute style cache setup should evaluate");

    assert_eq!(before, "rgb(1, 2, 3)|rgb(7, 8, 9)");
    let child_document = owner_document_handle_for_element_id(&vm, "detached-attribute-target");
    assert!(computed_style_cache_entry_count_for_document(&vm, child_document) > 0);

    let mutation_result = vm.eval(
        r#"
(() => {
  globalThis.__detachedAttributeStyleTarget.setAttribute('data-state', 'active');
  return [
    globalThis.__detachedAttributeStyleTarget.getAttribute('data-state'),
    globalThis.__detachedAttributeStyleTarget.hasAttribute('data-state'),
    globalThis.__detachedAttributeStyleFrame.contentDocument.querySelector('#detached-attribute-target[data-state="active"]') ===
      globalThis.__detachedAttributeStyleTarget
  ].join('|');
})()
"#,
    )
    .expect("live iframe attribute mutation should evaluate");
    assert_eq!(mutation_result, "active|true|true");

    let after = vm
        .eval(
            r#"
(() => {
  const frame = globalThis.__detachedAttributeStyleFrame;
  const outside = frame.contentWindow.getComputedStyle(globalThis.__detachedAttributeStyleOutside);
  const target = frame.contentWindow.getComputedStyle(globalThis.__detachedAttributeStyleTarget);
  const heldTarget = globalThis.__detachedAttributeStyleComputed;
  delete globalThis.__detachedAttributeStyleFrame;
  delete globalThis.__detachedAttributeStyleOutside;
  delete globalThis.__detachedAttributeStyleTarget;
  delete globalThis.__detachedAttributeStyleComputed;
  return `${outside.color}|${target.color}|${heldTarget.color}`;
})()
"#,
        )
        .expect("live iframe attribute style cache mutation should evaluate");

    assert_eq!(after, "rgb(1, 2, 3)|rgb(4, 5, 6)|rgb(4, 5, 6)");
    assert!(computed_style_cache_entry_count_for_document(&vm, child_document) > 0);
}

#[test]
fn inert_iframes_remain_windowless_after_src_and_srcdoc_changes() {
    let mut vm = new_storage_test_vm("https://inert-frame-navigation.test/");
    assert_eq!(vm.eval(r#"
        const owner = document.implementation.createHTMLDocument('');
        const frame = owner.createElement('iframe');
        owner.body.appendChild(frame);
        const results = [];
        const check = () => results.push(frame.contentDocument === null && frame.contentWindow === null && frame.getSVGDocument() === null);
        check();
        for (const src of ['about:blank', 'data:text/html,<p>opaque</p>', 'https://foreign.example/private']) {
          frame.src = src;
          check();
          frame.srcdoc = '<p>srcdoc</p>';
          check();
          frame.removeAttribute('srcdoc');
          check();
        }
        let error = '';
        try { frame.srcdoc = Symbol('srcdoc'); } catch (caught) { error = caught.name; }
        check();
        JSON.stringify([results.every(Boolean), error, owner.defaultView, frames.length])
    "#).unwrap(), r#"[true,"TypeError",null,0]"#);
}

#[test]
fn typed_style_map_retains_computed_sizes_and_unitless_line_height() {
    let mut vm = new_parsed_test_vm(
        "https://typed-computed-before-used-values.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const el=document.createElement('div');
  document.body.append(el);
  el.style.cssText='font-size:16px;width:50%;height:25%;margin-left:12.5%;min-width:auto;line-height:1.5';
  const map=el.computedStyleMap();
  const old=map.get('width');
  for (const [name,n] of [['width',50],['height',25],['margin-left',12.5]]) {
    const entry=map.get(name);
    if (entry.unit!=='percent' || entry.value!==n) return name;
  }
  if (map.get('min-width').value!=='auto') return 'minimum';
  const line=map.get('line-height');
  if (line.unit!=='number' || line.value!==1.5 || getComputedStyle(el).lineHeight!=='24px') return 'line-height';
  el.style.width='32px';
  if (old.value!==50 || map.get('width').value!==32) return 'snapshot';
  return 'ok';
})()
"##,
        )
        .expect("read computed sizes and line heights before used-value resolution");
    assert_eq!(result, "ok");
}

#[test]
fn computed_line_height_resolves_numbers_and_percentages() {
    let mut vm = new_storage_test_vm("https://computed-line-height.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('style');
  style.textContent = 'div { font-size: 16px; }';
  (document.documentElement || document.body || document).appendChild(style);
  const appendTarget = document.body || document.documentElement || document;
  const values = ['normal', '1', '10px', '10%'];
  return values.map(value => {
    const target = document.createElement('div');
    target.style.lineHeight = value;
    appendTarget.appendChild(target);
    return getComputedStyle(target).lineHeight;
  }).join('|');
})()
"#,
        )
        .expect("computed line-height should resolve numbers and percentages");

    assert_eq!(result, "normal|16px|10px|1.6px");
}

#[test]
fn computed_absolute_margins_serialize_identically_on_every_side() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-margin.test/",
        r#"<!doctype html><div id="target"></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const style = getComputedStyle(target);
  const sides = ['marginTop', 'marginLeft', 'marginBottom', 'marginRight',
                 'marginInlineStart', 'marginBlockEnd', 'margin'];
  return ['123456.5px', '-41006.25px', '3.125px'].map(value => {
    target.style.margin = value;
    return [...new Set(sides.map(side => style[side]))].join(',');
  }).join('|');
})()
"#,
        )
        .expect("physical and logical margins should use one length serializer");
    assert_eq!(result, "123457px|-41006.3px|3.125px");
}

#[test]
fn computed_margins_saturate_overflowing_percentages() {
    let mut vm = new_parsed_test_vm(
        "https://cssom-margin.test/",
        r#"<!doctype html><div style="width:400px"><div id="target"></div></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    let result = vm
        .eval(
            r#"
        const el = document.getElementById('target');
        const style = getComputedStyle(el);
        [
            'calc(-infinity * 1%)',
            'min(1px, -infinity * 1%)',
            'calc(infinity * 1%)',
            'calc(NaN * 1%)',
            'calc(25% + 3px)'
        ].map(value => {
            el.style.marginInline = value;
            return [style.marginLeft, style.marginRight].join(',');
        }).join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "-3.40282e+38px,-3.40282e+38px|-3.40282e+38px,-3.40282e+38px|",
            "3.40282e+38px,3.40282e+38px|0px,0px|103px,103px"
        )
    );
}

#[test]
fn computed_horizontal_auto_margins_resolve_to_pixels() {
    let mut vm = new_storage_test_vm("https://computed-auto-margin.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const style = document.createElement('style');
  style.textContent = `
    x { display: block; position: relative; width: 60px; }
    y { display: block; width: 40px; margin: auto; }
    #target { position: absolute; left: 0; right: 0; }`;
  (document.documentElement || document.body || document).appendChild(style);
  const wrapper = document.createElement('x');
  const target = document.createElement('y');
  target.id = 'target';
  wrapper.appendChild(target);
  (document.body || document.documentElement || document).appendChild(wrapper);
  const computed = getComputedStyle(target);
  return [
    computed.marginLeft,
    computed.marginRight,
    computed.left,
    computed.right
  ].join('|');
})()
"#,
        )
        .expect("computed auto margins should resolve against containing block width");

    assert_eq!(result, "10px|10px|0px|0px");
}

#[test]
fn computed_insets_absolutize_font_relative_lengths() {
    let mut vm = new_storage_test_vm("https://computed-inset-em.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  target.style.cssText = 'position: static; font-size: 10px; top: 1em; right: 2em; bottom: 3em; left: 4em';
  (document.body || document.documentElement || document).appendChild(target);
  const computed = getComputedStyle(target);
  return [
    computed.top,
    computed.right,
    computed.bottom,
    computed.left
  ].join('|');
})()
"#,
        )
        .expect("computed insets should resolve font-relative lengths");

    assert_eq!(result, "10px|20px|30px|40px");
}

#[test]
fn computed_positioned_insets_resolve_percentages_against_containing_block() {
    let mut vm = new_storage_test_vm("https://computed-inset-percent.test/");

    vm.eval(
        r#"
  const wrapper = document.createElement('div');
  wrapper.style.cssText = 'height: 20px; width: 40px; padding: 1px 2px';
  const target = document.createElement('div');
  target.style.cssText = 'position: relative; top: 10%; left: calc(25% - 2px)';
  wrapper.appendChild(target);
  (document.body || document.documentElement || document).appendChild(wrapper);
  const computed = getComputedStyle(target);
"#,
    )
    .expect("prepare geometry fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(r#"`${computed.top}|${computed.left}`"#)
        .expect("computed positioned insets should resolve percentages");

    assert_eq!(result, "2px|8px");
}

#[test]
fn computed_relative_auto_insets_resolve_against_opposite_side() {
    let mut vm = new_storage_test_vm("https://computed-relative-auto-inset.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = document.createElement('div');
  target.style.cssText = 'position: relative; top: auto; right: auto; bottom: 3px; left: 2px';
  (document.body || document.documentElement || document).appendChild(target);
  const computed = getComputedStyle(target);
  return `${computed.top}|${computed.right}|${computed.bottom}|${computed.left}`;
})()
"#,
        )
        .expect("computed relative auto insets should resolve against the opposite side");

    assert_eq!(result, "-3px|-2px|3px|2px");
}

#[test]
fn computed_absolute_auto_insets_resolve_against_containing_block() {
    let mut vm = new_storage_test_vm("https://computed-absolute-auto-inset.test/");

    vm.eval(
        r#"
  const wrapper = document.createElement('div');
  wrapper.style.cssText = 'position: relative; height: 20px; width: 40px';
  const target = document.createElement('div');
  target.style.cssText = 'position: absolute; top: auto; right: 4px; bottom: 3px; left: auto';
  wrapper.appendChild(target);
  (document.body || document.documentElement || document).appendChild(wrapper);
  const computed = getComputedStyle(target);
"#,
    )
    .expect("prepare geometry fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(r#"`${computed.top}|${computed.right}|${computed.bottom}|${computed.left}`"#)
        .expect("computed absolute auto insets should resolve against the containing block");

    assert_eq!(result, "17px|4px|3px|36px");
}

#[test]
fn computed_absolute_grid_insets_use_the_assigned_area() {
    let mut vm = new_rendered_test_vm(
        "https://computed-absolute-grid-inset.test/",
        r#"<!doctype html><style>
        span { display:grid; grid-template-columns:100px 100px; position:absolute; grid-column:2 }
        </style><span>abc<span id="target">def</span></span>"#,
    );
    assert_eq!(
        vm.eval("getComputedStyle(document.getElementById('target')).left")
            .unwrap(),
        "0px"
    );
}

#[test]
fn computed_absolute_insets_use_published_local_geometry() {
    use moli_page_types::LayoutPolicy;
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = new_parsed_test_vm(
            "https://computed-inset-geometry.test/",
            r#"<!doctype html><style>
            html, body { margin:0; padding:0 }
            .box { position:relative; width:240px; height:100px }
            .child { position:absolute; width:40px; height:20px }
            .move { margin-left:64px; margin-top:27px }
            .grid { display:grid }
            .edge { right:12px; top:0 }
            .pad { padding:10px; border:5px solid }
            .scaled { transform:scale(2); transform-origin:0 0 }
            .percent { top:50%; left:50% }
            .text { position:relative; font:20px/1 monospace }
            </style>
            <div class="box"><div class="child"></div></div>
            <div class="box move"><div class="child"></div></div>
            <div class="box grid"><div class="child edge"></div></div>
            <div class="box pad"><div class="child percent"></div></div>
            <div class="box scaled"><div class="child percent"></div></div>
            <div><span class="text">Hi<span class="child edge"></span></span></div>"#,
        );
        vm.set_layout_policy(policy);
        if policy == LayoutPolicy::Lazy {
            publish_layout_for_test(&mut vm);
        }
        let result = vm
            .eval(
                r#"
            Array.from(document.querySelectorAll('.child'), el => {
                const cs = getComputedStyle(el);
                const values = [cs.left, cs.top, cs.right, cs.bottom];
                if (el.parentElement.className === 'text') {
                    const r = el.getBoundingClientRect();
                    const p = el.parentElement.getBoundingClientRect();
                    const left = parseFloat(values[0]);
                    return [left < 0 && Math.abs(left - (r.left - p.left)) < 0.03,
                            values[1], values[2],
                            Math.abs(parseFloat(values[3]) - (p.height - r.height)) < 0.03];
                }
                return values;
            }).join('|')
        "#,
            )
            .unwrap();
        assert_eq!(
            result,
            "0px,0px,200px,80px|0px,0px,200px,80px|188px,0px,12px,80px|130px,60px,90px,40px|120px,50px,80px,30px|true,0px,12px,true",
            "{policy:?}"
        );
    }
}

#[test]
fn computed_positioned_insets_preserve_margins_and_physical_axes() {
    let mut vm = new_rendered_test_vm(
        "https://computed-inset-axes.test/",
        r#"<!doctype html><style>
        section { position:relative; width:240px; height:100px }
        b { position:absolute; width:40px; height:20px }
        .logical { inset-inline-start:12px; inset-block-start:6px }
        </style>
        <section dir="rtl"><b class="logical"></b></section>
        <section style="writing-mode:vertical-rl"><b class="logical"></b></section>
        <section><b style="left:50%; top:25%; margin:3px 7px 12px 13px"></b></section>
        <section><b style="left:10px; top:15px; right:20px; bottom:25px"></b></section>
        <section style="zoom:2"><b style="right:12px; bottom:7px"></b></section>
        <section style="transform:scale(2)"><b style="position:fixed; right:12px; top:0"></b></section>
        <section style="overflow:auto; padding:10px"><div style="width:150px; height:50px">
          <b style="position:sticky; left:50%; top:25%"></b></div></section>
        <section><b style="position:relative; left:50%; top:3px">Hi</b></section>"#,
    );
    let result = vm
        .eval(
            r#"
        Array.from(document.querySelectorAll('b'), el => {
            const cs = getComputedStyle(el);
            return [cs.left, cs.top, cs.right, cs.bottom];
        }).join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "188px,6px,12px,74px|194px,12px,6px,68px|120px,25px,60px,40px|10px,15px,20px,25px|188px,73px,12px,7px|188px,0px,12px,80px|120px,25px,auto,auto|50%,3px,auto,-3px"
    );
}

#[test]
fn computed_absolute_insets_follow_layout_publication_and_skip_mock_geometry() {
    use moli_page_types::LayoutPolicy;
    let mut vm = new_parsed_test_vm(
        "https://computed-inset-publication.test/",
        r#"<!doctype html><section style="position:relative; width:240px; height:100px">
        <div style="position:absolute; left:50%; top:12px; width:40px; height:20px"></div>
        </section>"#,
    );
    vm.set_layout_policy(LayoutPolicy::Lazy);
    let reads = vm.layout_pass_observability_for_test().1;
    vm.eval(
        r#"
        const item = document.querySelector('div');
        const cs = getComputedStyle(item);
        const edges = () => [cs.left, cs.top, cs.right, cs.bottom].join(',');
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("edges()").unwrap(), "50%,12px,auto,auto");
    assert_eq!(vm.layout_pass_observability_for_test().1, reads);
    publish_layout_for_test(&mut vm);
    assert_eq!(vm.eval("edges()").unwrap(), "120px,12px,80px,68px");
    vm.eval("item.parentElement.style.width = '320px'; item.style.left = '25%'")
        .unwrap();
    assert_eq!(vm.eval("edges()").unwrap(), "120px,12px,80px,68px");
    publish_layout_for_test(&mut vm);
    assert_eq!(vm.eval("edges()").unwrap(), "80px,12px,200px,68px");
    vm.set_layout_policy(LayoutPolicy::Mock);
    assert_eq!(vm.eval("edges()").unwrap(), "25%,12px,auto,auto");
    vm.set_layout_policy(LayoutPolicy::Lazy);
    vm.eval("item.style.display = 'none'").unwrap();
    publish_layout_for_test(&mut vm);
    assert_eq!(vm.eval("edges()").unwrap(), "25%,12px,auto,auto");
}

#[test]
fn computed_grid_column_auto_and_unset_resolve_to_auto() {
    let mut vm = new_storage_html_test_vm("https://computed-grid-column-auto.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const unset = document.createElement('div');
  const auto = document.createElement('div');
  const positioned = document.createElement('div');
  auto.style.cssText = 'grid-column: auto';
  positioned.style.cssText = 'grid-column: 2';
  const body = document.body || document.documentElement || document;
  body.appendChild(unset);
  body.appendChild(auto);
  body.appendChild(positioned);
  const value = (element) => {
    const style = getComputedStyle(element);
    return `${style.getPropertyValue('grid-column-start')}/${style.getPropertyValue('grid-column-end')}`;
  };
  return [value(unset), value(auto), value(positioned)].join('|');
})()
"#,
        )
        .expect("computed grid-column auto/unset values should resolve");

    assert_eq!(result, "auto/auto|auto/auto|2/auto");
}

#[test]
fn computed_absolute_logical_inline_insets_resolve_physical_sides() {
    let mut vm = new_rendered_test_vm(
        "https://computed-logical-inline-inset.test/",
        r#"<!doctype html><style>
        .ifc { position:relative; font:20px/1 Ahem }
        .relpos { position:relative }
        .target { position:absolute; width:5em; height:1em; top:1em }
        .fix-start { inset-inline-start:0 }
        .fix-end { inset-inline-end:0 }
        </style>
        <div class="ifc">
          Lorem
          <span class="relpos">
            ipsum dolor
            <div class="target fix-start" id="start"></div>
            <div class="target fix-end" id="end"></div>
          </span>
          sit amet
        </div>"#,
    );
    let result = vm.eval(r#"
        const a = document.getElementById('start');
        const b = document.getElementById('end');
        const start = getComputedStyle(a);
        const end = getComputedStyle(b);
        const free = a.parentElement.getBoundingClientRect().width - a.getBoundingClientRect().width;
        [start.left, Math.abs(parseFloat(start.right) - free) < 0.03,
         Math.abs(parseFloat(end.left) - free) < 0.03, end.right].join('|')
    "#).unwrap();
    assert_eq!(result, "0px|true|true|0px");
}

#[test]
fn computed_shorthands_serialize_resolved_longhands_and_aliases() {
    let mut vm = new_parsed_test_vm(
        "https://computed-shorthands.test/",
        r#"<!doctype html>
<style>
  #target {
    font-synthesis: none;
    text-wrap: nowrap balance;
    scroll-timeline: --first inline, --second x;
    gap: 2px 3px;
  }
  #target::before { content: ""; font-synthesis: oblique-only; }
</style>
<div id="target"></div>"#,
    );
    let observed = vm
        .eval(
            r#"
(() => {
  const target = document.getElementById('target');
  const style = getComputedStyle(target);
  const read = name => style.getPropertyValue(name);
  const values = [
    read('font-synthesis'),
    read('text-wrap'),
    read('scroll-timeline'),
    read('grid-gap'),
    read('all'),
    getComputedStyle(target, '::before').getPropertyValue('font-synthesis'),
  ];
  target.style.setProperty('font-synthesis-style', 'auto');
  target.style.setProperty('scroll-timeline-axis', 'inline');
  return JSON.stringify([...values, read('font-synthesis'), read('scroll-timeline')]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&observed).unwrap(),
        serde_json::json!([
            "none",
            "nowrap balance",
            "--first inline, --second x",
            "2px 3px",
            "",
            "oblique-only",
            "style",
            ""
        ]),
    );
}

#[test]
fn computed_style_property_names_follow_cssom_order() {
    let mut vm = new_storage_test_vm("https://computed-style-order.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const styleElement = document.createElement('style');
  styleElement.textContent = `
    #target {
      background-position-x: 25%;
      grid-auto-columns: 17px;
      object-fit: cover;
      overflow-wrap: anywhere;
      pointer-events: none;
      white-space-collapse: preserve;
    }
  `;
  (document.head || document.documentElement || document).appendChild(styleElement);
  const target = document.createElement('div');
  target.id = 'target';
  target.style.setProperty('--zeta-token', 'zeta');
  target.style.setProperty('--alpha-token', 'alpha');
  (document.body || document.documentElement || document).appendChild(target);
  const style = getComputedStyle(target);
  const properties = Array.from(style);
  const sorted = properties.slice().sort((left, right) => {
    const segment = name => name.startsWith('--') ? 2 : name.startsWith('-') ? 1 : 0;
    if (segment(left) !== segment(right)) {
      return segment(left) - segment(right);
    }
    return left < right ? -1 : left > right ? 1 : 0;
  });
  const values = Object.fromEntries([
    'background-position-x',
    'grid-auto-columns',
    'object-fit',
    'overflow-wrap',
    'pointer-events',
    'white-space-collapse',
  ].map(name => [name, style.getPropertyValue(name)]));
  return JSON.stringify({
    count: properties.length,
    sorted: properties.join('\n') === sorted.join('\n'),
    unique: new Set(properties).size === properties.length,
    indexed: properties.every((name, index) => style[index] === name && style.item(index) === name),
    outOfRange: style.item(style.length),
    includesDirection: properties.includes('direction'),
    includesUnicodeBidi: properties.includes('unicode-bidi'),
    excludesShorthands: !properties.includes('margin') &&
      !properties.includes('mask') && !properties.includes('padding-block'),
    customOrder: properties.indexOf('--alpha-token') < properties.indexOf('--zeta-token'),
    values,
  });
})()
"#,
        )
        .expect("computed style property names should be enumerable");

    let result: serde_json::Value = serde_json::from_str(&result).expect("valid JSON summary");
    assert!(result["count"].as_u64().is_some_and(|count| count >= 268));
    for key in [
        "sorted",
        "unique",
        "indexed",
        "includesDirection",
        "includesUnicodeBidi",
        "excludesShorthands",
        "customOrder",
    ] {
        assert_eq!(
            result[key],
            serde_json::json!(true),
            "failed invariant {key}"
        );
    }
    assert_eq!(result["outOfRange"], serde_json::json!(""));
    assert_eq!(result["values"]["background-position-x"], "25%");
    assert_eq!(result["values"]["grid-auto-columns"], "17px");
    assert_eq!(result["values"]["object-fit"], "cover");
    assert_eq!(result["values"]["overflow-wrap"], "anywhere");
    assert_eq!(result["values"]["pointer-events"], "none");
    assert_eq!(result["values"]["white-space-collapse"], "preserve");
}

#[test]
fn computed_style_for_unstyled_pseudos_tracks_inherited_attribute_changes() {
    let mut vm = new_parsed_test_vm(
        "https://computed-pseudo-inheritance.test/",
        r#"<!doctype html>
        <style>
          section { font-size: 10px; }
          section > div { font-size: attr(data-size type(<percentage>)); }
        </style>
        <section><div id="target" data-size="150%"></div></section>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const target = document.getElementById('target');
  const styles = ['::first-letter', '::first-line', '::selection', '::before']
      .map(pseudo => getComputedStyle(target, pseudo));
  const read = () => styles.map(style => style.fontSize).join(' ');
  const before = read();
  target.setAttribute('data-size', '300%');
  const changed = read();
  const originatingSize = getComputedStyle(target).fontSize;
  target.parentElement.style.fontSize = '20px';
  const inherited = read();
  target.parentElement.style.removeProperty('font-size');
  target.setAttribute('data-size', '150%');
  return [before, changed, originatingSize, inherited, read()].join('|');
})()"#,
        )
        .expect("computed pseudo styles should follow their originating element");
    assert_eq!(
        result,
        "15px 15px 15px 15px|30px 30px 30px 30px|30px|60px 60px 60px 60px|15px 15px 15px 15px"
    );
}

#[test]
fn filter_lists_recompute_units_colors_and_bounded_percentages() {
    let mut vm = new_storage_html_test_vm("https://computed-filter-lists.test/");
    let result = vm.eval(r##"
        (() => {
            const parent = document.body.appendChild(document.createElement('div'));
            const el = parent.appendChild(document.createElement('div'));
            const specified = 'drop-shadow(currentcolor 1em 4px 2px) blur(0.5em) grayscale(100%) saturate(200%)';
            const live = getComputedStyle(el);
            for (const name of ['filter','backdrop-filter']) {
                parent.style.cssText = 'color: red; font-size: 20px';
                el.style.setProperty(name, 'drop-shadow(1em 4px 2px currentcolor) blur(.5em) grayscale(200%) saturate(200%)');
                if (el.style.getPropertyValue(name) !== specified) return name + ' ' + el.style.cssText;
                const value = () => live.getPropertyValue(name);
                if (value() !== 'drop-shadow(rgb(255, 0, 0) 20px 4px 2px) blur(10px) grayscale(1) saturate(2)')
                    return name + ' initial ' + value();
                el.style.setProperty(name, 'contrast(20%) blur(-1px)');
                parent.style.cssText = 'color: blue; font-size: 12px';
                if (value() !== 'drop-shadow(rgb(0, 0, 255) 12px 4px 2px) blur(6px) grayscale(1) saturate(2)')
                    return name + ' changed ' + value();
                if (el.style.removeProperty(name) !== specified || value() !== 'none') return name + ' reset';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_map_uses_stylo_item_boundaries_and_decoded_identifiers() {
    let mut vm = new_parsed_test_vm("https://typed-om-grammar.test/", "<!doctype html><body>");
    let result = vm.eval(r#"
        (() => {
          const el = document.body;
          const map = el.computedStyleMap();
          el.style.backgroundImage = 'none, linear-gradient(red, blue), none';
          const images = map.getAll('background-image');
          if (images.length !== 3 || images[0].value !== 'none' ||
              images[1].constructor !== CSSImageValue || images[2].value !== 'none') return 'gradient';
          el.style.animationName = 'foo\\+bar, "none", none';
          const names = map.getAll('animation-name');
          if (names[0].value !== 'foo+bar' || String(names[0]) !== 'foo\\+bar' ||
              names[1].constructor !== CSSStyleValue || String(names[1]) !== '"none"' ||
              names[2].value !== 'none') return 'names ' + names;
          el.style.borderTopLeftRadius = '17px';
          // CSS Typed OM border-radius.html distinguishes a specified scalar
          // from a computed pair, including when both radii are equal.
          const specified = el.attributeStyleMap.get('border-top-left-radius');
          if (!(specified instanceof CSSUnitValue) || specified.unit !== 'px' ||
              specified.value !== 17) return 'specified radius';
          const radius = map.get('border-top-left-radius');
          if (radius.constructor !== CSSStyleValue || String(radius) !== '17px') return 'radius';
          el.style.borderTopLeftRadius = '17px 12px';
          const ellipse = map.get('border-top-left-radius');
          if (ellipse.constructor !== CSSStyleValue || String(ellipse) !== '17px 12px' ||
              String(radius) !== '17px') return 'ellipse';
          el.style.alignItems = 'center';
          if (map.get('align-items').value !== 'center') return 'center';
          el.style.alignItems = 'safe center';
          if (map.get('align-items').constructor !== CSSStyleValue) return 'safe';
          return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_map_keeps_registered_components_at_native_precision() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-registered-lists.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
        (() => {
          const map = document.body.computedStyleMap();
          for (const [name, syntax, initialValue] of [
            ['--comma', '<number>#', '123.45678, 2.5'],
            ['--space', '<number>+', '123.45678 2.5']
          ]) {
            CSS.registerProperty({name, syntax, initialValue, inherits: false});
            const items = map.getAll(name);
            if (items.length !== 2 || items[0].value !== Math.fround(123.45678) ||
                items[1].value !== 2.5 || map.get(name).value !== items[0].value) return name + items;
          }
          return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn computed_map_resolves_scoped_functions_before_snapshotting_custom_values() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-functions.test/",
        "<!doctype html><style>@function --answer() { result: 42px; } #target { --resolved: --answer(); }</style><div id=target></div>",
    );
    assert_eq!(
        vm.eval(
            r#"
        const map = target.computedStyleMap();
        [map.get('--resolved'), new Map(map).get('--resolved')[0]].join()
    "#
        )
        .unwrap(),
        "42px,42px"
    );
}

#[test]
fn computed_map_and_cssom_expand_only_custom_function_tokens() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-functions.test/",
        r#"<!doctype html><style>
            @function --answer() { result: 42px; }
            @function --n() { result: 42; }
            #target { --sample: "--answer()" calc(--answer() + 2px) --answer() foo--answer();
                      --pair: --n()--n(); --unit: --n()px; }
         </style><div id=target></div>"#,
    );
    assert_eq!(
        vm.eval(r#"
        const map = target.computedStyleMap();
        const expected = '"--answer()" calc(42px + 2px) 42px foo--answer()';
        const all = [map.get('--sample'), map.getAll('--sample')[0], new Map(map).get('--sample')[0]];
        const style = getComputedStyle(target);
        const css = style.getPropertyValue('--sample');
        const pair = style.getPropertyValue('--pair').trim();
        const unit = style.getPropertyValue('--unit').trim();
        pair === '42/**/42' && unit === '42/**/px' &&
        String(map.get('--pair')).trim() === pair && String(map.get('--unit')).trim() === unit &&
        all.every(v => v instanceof CSSUnparsedValue && String(v).trim() === expected)
            && css.trim() === expected ? 'ok' : JSON.stringify([...all.map(String), css, pair, unit])
        "#).unwrap(),
        "ok"
    );
}

#[test]
fn computed_map_keeps_shadow_layers_together_and_resolves_the_sampled_color() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-shadows.test/",
        r#"<!doctype html><div id=target style="color: red; box-shadow: 1px 2px, inset blue 3px 4px; text-shadow: 1px 2px"></div>"#,
    );
    assert_eq!(
        vm.eval(r#"
        const map = target.computedStyleMap();
        const initial = map.get('box-shadow');
        target.style.color = 'lime';
        const entries = new Map(map);
        [String(initial), map.getAll('box-shadow').length, String(map.get('text-shadow')),
            String(entries.get('box-shadow')[0]), String(target.attributeStyleMap.get('text-shadow'))].join('|')
        "#).unwrap(),
        "rgb(255, 0, 0) 1px 2px 0px 0px, rgb(0, 0, 255) 3px 4px 0px 0px inset|1|rgb(0, 255, 0) 1px 2px 0px|rgb(0, 255, 0) 1px 2px 0px 0px, rgb(0, 0, 255) 3px 4px 0px 0px inset|1px 2px"
    );
}

#[test]
fn computed_style_uses_resolved_colors_and_shadow_layers_from_the_same_sample() {
    let mut vm = new_parsed_test_vm("https://cssom-colors.test/", "<!doctype html><body>");
    assert_eq!(vm.eval(r#"(() => {
 const el=document.body;
 el.style.cssText = 'color: #123; background-color: #1234; border: solid currentColor; outline-color: rebeccapurple; box-shadow: 1px 2px currentcolor, 2px 3px LinkText; text-shadow: 1px 1px MenuText; font-size: 13.5px; line-height:1.25';
 const cs = getComputedStyle(el);
 const out = ['color','backgroundColor','borderTopColor','outlineColor','boxShadow','textShadow','lineHeight'].map(k=>cs[k]);
 el.style.color='rgb(90,60,30)';
 out.push(cs.boxShadow);
 el.style.textShadow='1px 1px NotMenuText';
 out.push(cs.textShadow);
 el.style.textShadow='1px 1px color-mix(in srgb, rgb(0,0,0), white)';
 out.push(cs.textShadow);
 return out.join("|");
})()"#).unwrap(),
        concat!(
            "rgb(17, 34, 51)|rgba(17, 34, 51, 0.267)|rgb(17, 34, 51)|rgb(102, 51, 153)|",
            "rgb(17, 34, 51) 1px 2px 0px 0px, rgb(0, 0, 238) 2px 3px 0px 0px|",
            "rgb(0, 0, 0) 1px 1px 0px|16.875px|",
            "rgb(90, 60, 30) 1px 2px 0px 0px, rgb(0, 0, 238) 2px 3px 0px 0px|",
            "rgb(0, 0, 0) 1px 1px 0px|color(srgb 0.5 0.5 0.5) 1px 1px 0px"
        ));
}

#[test]
fn computed_style_box_lengths_use_the_winning_declaration_and_update_the_basis() {
    let mut vm = new_parsed_test_vm("https://cssom-box-values.test/", "<!doctype html><body>");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Mock);
    assert_eq!(vm.eval(r#"
(() => {
    const sheet = document.createElement('style');
    sheet.textContent = `
        #parent { width: 400px; height: 200px }
        #child {
           position: relative; font-size: 12px;
           width: 50% !important; height: 25% !important;
           margin-left: calc(10% + 2px) !important; right: 1.5em !important;
        }
    `;
    document.head.appendChild(sheet);
    const parent = document.createElement('div'), child = document.createElement('div');
    parent.id = 'parent'; child.id = 'child';
    child.style.cssText = 'width: 10%; height: 70%; margin-left: 20%; right: 9px';
    parent.appendChild(child);
    document.body.appendChild(parent);
    const style = getComputedStyle(child);
    const read = () => [style.width, style.height, style.marginLeft, style.left, style.right].join(',');
    const first = read();
    parent.style.width = '500px';
    parent.style.height = '320px';
    return first + '|' + read();
})()
"#).unwrap(), "200px,50px,42px,-18px,18px|250px,80px,52px,-18px,18px");
}

#[test]
fn custom_function_definitions_follow_owner_replacement_and_media_changes() {
    let mut vm = new_parsed_test_vm(
        "https://typed-om-functions.test/",
        r#"<!doctype html><style>@function --f() { result: first; }</style>
        <style id=owner>@function --f() { result: second; }</style>
        <div id=target style="--v: --f()"></div>"#,
    );
    assert_eq!(vm.eval(r#"
        const map = target.computedStyleMap(), style = getComputedStyle(target);
        const read = () => [String(map.get('--v')).trim(), style.getPropertyValue('--v').trim()].join('/');
        const values = [read()];
        owner.sheet.insertRule('div { color: green }');
        values.push(read());
        owner.sheet.media.mediaText = 'print';
        values.push(read());
        owner.textContent = '@function --f() { result: replacement; }';
        values.push(read());
        owner.remove();
        values.push(read());
        values.join(',');
    "#).unwrap(), "second/second,second/second,first/first,replacement/replacement,first/first");
}

#[test]
fn registered_properties_respect_inheritance_across_shadow_boundaries() {
    let mut vm = new_parsed_test_vm("https://css.test/", "<!doctype html><body><div></div>");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector('div');
  const root = host.attachShadow({mode:'open'});
  const child = root.appendChild(document.createElement('span'));
  for (const [name, inherits] of [['--shared',true], ['--local',false]]) {
    CSS.registerProperty({name, syntax:'<integer>', inherits, initialValue:'7'});
    host.style.setProperty(name, '3');
  }
  const style = getComputedStyle(child);
  const read = () => ['--shared', '--local'].map(name => style.getPropertyValue(name)).join();
  const before = read();
  host.style.setProperty('--shared', '5');
  return before + '|' + read();
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "3,7|5,7");
}
