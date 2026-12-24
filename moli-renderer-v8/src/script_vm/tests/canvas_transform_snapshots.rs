use super::*;

#[test]
fn pattern_transform_keeps_its_previous_matrix_after_alias_errors() {
    let mut vm = new_parsed_test_vm(
        "https://pattern-transform-keeps-its-previous.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const tile = document.createElement('canvas');
  tile.width = 8;
  tile.height = 4;
  const src = tile.getContext('2d');
  src.fillStyle = 'red';
  src.fillRect(0, 0, 4, 4);
  src.fillStyle = 'lime';
  src.fillRect(4, 0, 4, 4);
  const ctx = document.createElement('canvas').getContext('2d');
  const pattern = ctx.createPattern(tile, 'repeat');
  pattern.setTransform({e: 4});
  const log = [];
  try {
    pattern.setTransform({get e() { log.push('e'); return 1; },
                          get m41() { log.push('m41'); return 2; }});
    return 'accepted';
  } catch (error) {
    log.push(error.name);
  }
  ctx.imageSmoothingEnabled = false;
  ctx.fillStyle = pattern;
  ctx.fillRect(0, 0, 8, 4);
  for (const x of [1, 5]) log.push(ctx.getImageData(x, 1, 1, 1).data.join(','));
  return log.join('|');
})()
"#,
        )
        .expect("preserve pattern transforms after invalid matrix aliases");
    assert_eq!(result, "e|m41|TypeError|0,255,0,255|255,0,0,255");
}

#[test]
fn canvas_transform_snapshots_copy_native_state_with_brands_and_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-transform.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            const realms = [globalThis, document.getElementById('child').contentWindow];
            const checks = [];
            for (let owner = 0; owner < 2; owner++) for (let callee = 0; callee < 2; callee++)
                for (const kind of ['element', 'offscreen'])
                    checks.push(...probe(realms[owner], realms[callee], kind, 'window-' + owner + '-' + callee + '-' + kind));
            globalThis.__canvasTransformChecks = checks;
            return checks.length;
        }})()"#,
        include_str!("canvas_transform_snapshots.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "600");
    assert_eq!(
        vm.eval("JSON.stringify(__canvasTransformChecks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn canvas_transform_snapshots_accept_registered_native_proxies_and_share_paint_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-transform-native.test/");
    vm.eval(
        r#"document.body.innerHTML = '<iframe id=child></iframe>';
        globalThis.nativeCanvasContexts = [document.createElement('canvas'), new OffscreenCanvas(96,96)]
            .map(canvas => canvas.getContext('2d'));
        for (const ctx of nativeCanvasContexts) ctx.setTransform(1,0,0,1,20,0);"#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "nativeCanvasContexts");
        let value = global.get(scope, key.into()).unwrap();
        let contexts = v8::Local::<v8::Array>::try_from(value).unwrap();
        let proxies = v8::Array::new(scope, 0);
        for index in 0..contexts.length() {
            let value = contexts.get_index(scope, index).unwrap();
            let context = v8::Local::<v8::Object>::try_from(value).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, context, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            assert_eq!(proxies.set_index(scope, index, proxy.into()), Some(true));
        }
        let key = crate::util::v8str(scope, "nativeCanvasContextProxies");
        assert_eq!(
            global.create_data_property(scope, key.into(), proxies.into()),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
            const realms = [globalThis, document.getElementById('child').contentWindow];
            for (let index=0;index<2;index++) {
                const ctx=nativeCanvasContexts[index], proxy=nativeCanvasContextProxies[index];
                const name=index===0?'CanvasRenderingContext2D':'OffscreenCanvasRenderingContext2D';
                for (const realm of realms) {
                    const get=realm[name].prototype.getTransform;
                    const matrix=get.call(proxy);
                    if(matrix.e!==20 || !(matrix instanceof realm.DOMMatrix)) throw Error('native proxy snapshot');
                    matrix.e=80;
                    if(get.call(ctx).e!==20) throw Error('snapshot mutated paint state');
                    let rejected=false;
                    try {get.call(new Proxy(proxy,{}));} catch(error) {rejected=error instanceof realm.TypeError;}
                    if(!rejected) throw Error('author proxy accepted');
                }
                ctx.beginPath(); ctx.rect(0,0,10,10); ctx.fill();
                if(ctx.getImageData(25,5,1,1).data[3]!==255 || ctx.getImageData(5,5,1,1).data[3]!==0)
                    throw Error('snapshot transform differs from native painting');
                ctx.__moliCanvasPathState=0;
                Object.setPrototypeOf(ctx,null); Object.freeze(ctx);
                if(globalThis[name].prototype.getTransform.call(ctx).e!==20) throw Error('native identity lost');
            }
            return true;
        })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn resizing_during_a_hit_query_only_clears_the_default_path() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-hit-resize-path.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext('2d');
  const external = new Path2D();
  external.rect(0, 0, 10, 10);
  ctx.rect(0, 0, 10, 10);
  const reset = { valueOf() { canvas.width = canvas.width; return 2; } };
  const before = ctx.isPointInPath(2, 2);
  const after = ctx.isPointInPath(2, reset);
  ctx.translate(20, 0);
  const moved = ctx.isPointInPath(external, 2, 2);
  const restored = ctx.isPointInPath(external, 2, reset);
  return [before, after, moved, restored, ctx.isPointInPath(2, 2)].join('|');
})()
"#,
        )
        .expect("read canvas paths after reentrant dimension changes");
    assert_eq!(result, "true|false|false|true|false");
}

#[test]
fn round_rect_records_the_transform_after_radius_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://round-rect-records-the-transform.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const reads = [];
  ctx.roundRect(0, 0, 6, 6, {
    get x() { reads.push('x'); ctx.translate(10, 0); return 1; },
    get y() { reads.push('y'); return 1; }
  });
  ctx.resetTransform();
  ctx.fill();
  const alpha = x => ctx.getImageData(x, 2, 1, 1).data[3];
  return [reads.join(), alpha(2), alpha(12)].join('|');
})()
"#,
        )
        .expect("observe transforms changed by roundRect radius getters");
    assert_eq!(result, "x,y|0|255");
}

#[test]
fn path2d_append_snapshots_geometry_after_matrix_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://path2d-addpath-conversion.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const source = new Path2D();
  const target = new Path2D();
  source.rect(0, 0, 2, 2);
  target.addPath(source, {
    get e() {
      source.rect(4, 0, 2, 2);
      return 10;
    }
  });
  source.rect(8, 0, 2, 2);
  const ctx = document.createElement('canvas').getContext('2d');
  const hit = (path, x) => ctx.isPointInPath(path, x, 1);
  return [hit(target, 1), hit(target, 11), hit(target, 15),
          hit(target, 19), hit(source, 9)].join('|');
})()
"#,
        )
        .expect("capture Path2D geometry after reading the append transform");
    assert_eq!(result, "false|true|true|false|true");
}

#[test]
fn draw_image_snapshots_transform_after_coordinate_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://draw-image-snapshots-transform-after-coordinate.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const source = new OffscreenCanvas(1, 1);
                const paint = source.getContext("2d");
                paint.fillStyle = "red";
                paint.fillRect(0, 0, 1, 1);
                for (const canvas of [document.createElement("canvas"), new OffscreenCanvas(8, 8)]) {
                    const ctx = canvas.getContext("2d");
                    const pixel = (x, y) => ctx.getImageData(x, y, 1, 1).data.join();
                    ctx.drawImage(source, {valueOf() { ctx.translate(4, 3); return 0; }}, 0);
                    check(pixel(4, 3) === "255,0,0,255" && pixel(0, 0) === "0,0,0,0", "translation");
                    const sentinel = {};
                    const error = caught(() => ctx.drawImage(source,
                        {valueOf() { ctx.resetTransform(); return 0; }},
                        {valueOf() { throw sentinel; }}));
                    check(error === sentinel, "conversion exception");
                    check(pixel(4, 3) === "255,0,0,255" && pixel(0, 0) === "0,0,0,0", "no partial draw");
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
fn draw_image_maps_destination_after_translation_and_scale() {
    let mut vm = new_storage_html_test_vm("https://draw-image-axis-transform.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const source = document.createElement('canvas');
            source.width = 2; source.height = 1;
            const s = source.getContext('2d');
            s.fillStyle = 'red'; s.fillRect(0,0,1,1);
            s.fillStyle = 'blue'; s.fillRect(1,0,1,1);
            for (const dest of [document.createElement('canvas'), new OffscreenCanvas(8,5)]) {
                dest.width = 8; dest.height = 5;
                const ctx = dest.getContext('2d');
                ctx.imageSmoothingEnabled = false;
                ctx.translate(1,1);
                ctx.scale(2,2);
                ctx.drawImage(source,1,0);
                const pixel = (x,y) => ctx.getImageData(x,y,1,1).data.join();
                if (pixel(1,0) !== '0,0,0,0' || pixel(3,1) !== '255,0,0,255' ||
                    pixel(4,2) !== '255,0,0,255' || pixel(6,1) !== '0,0,255,255') return 'scale';
                ctx.setTransform(1,0,0,1,-1,3);
                ctx.drawImage(source,1,0,1,1,1,0,3,1);
                if (pixel(0,3) !== '0,0,255,255' || pixel(3,3) !== '0,0,0,0') return 'crop';
                ctx.setTransform(1,2,2,4,0,0);
                ctx.drawImage(source,0,0);
                if (pixel(0,0) !== '0,0,0,0') return 'singular';
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn two_axis_transforms_check_arity_before_converting_and_update_atomically() {
    let mut vm = new_storage_html_test_vm("https://canvas-transform-arity.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(8, 8)]) {
                const ctx = canvas.getContext('2d');
                for (const method of ['translate', 'scale']) {
                    const marker = {};
                    const order = [];
                    const x = {valueOf() { order.push('x'); return 3; }};
                    const y = {valueOf() { order.push('y'); throw marker; }};
                    ctx.resetTransform();
                    try { ctx[method](x); return 'arity'; }
                    catch (e) { if (!(e instanceof TypeError) || order.length) return 'early ' + method; }
                    try { ctx[method](x, y); return 'missing exception'; }
                    catch (e) { if (e !== marker || order.join() !== 'x,y') return 'order'; }
                    ctx[method](Infinity, 4);
                    if (!ctx.getTransform().isIdentity) return 'partial update';
                    ctx[method](3, 4);
                    const m = ctx.getTransform();
                    const actual = method === 'translate' ? [m.e, m.f] : [m.a, m.d];
                    if (actual.join() !== '3,4') return method;
                }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn rotate_requires_an_angle_and_preserves_state_after_failed_conversion() {
    let mut vm = new_storage_html_test_vm("https://canvas-rotate-argument.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const ctx = canvas.getContext('2d');
              ctx.translate(3, 5);
              for (const args of [[], [Symbol()]]) {
                try { ctx.rotate(...args); return 'accepted'; }
                catch (e) { if (!(e instanceof TypeError)) return 'type'; }
              }
              const sentinel = {};
              try { ctx.rotate({valueOf() {throw sentinel;}}); return 'converted'; }
              catch (e) { if (e !== sentinel) return 'error'; }
              ctx.rotate(undefined);
              ctx.rotate(Infinity);
              let calls = 0;
              ctx.rotate({valueOf() {calls++;return Math.PI/2;}});
              const m = ctx.getTransform();
              if (calls !== 1 || Math.abs(m.a) > 1e-6 || Math.abs(m.b - 1) > 1e-6 ||
                  Math.abs(m.c + 1) > 1e-6 || Math.abs(m.d) > 1e-6 || m.e !== 3 || m.f !== 5) return 'matrix';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}
