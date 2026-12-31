use super::{canvas_paths::canvas_pixels, *};

fn check(script: &str, expected: &str) {
    for constructor in [
        "document.createElement('canvas')",
        "new OffscreenCanvas(96,96)",
    ] {
        let mut vm = new_storage_test_vm("https://canvas-arguments.test/");
        let result = vm
            .eval(&format!(
                r#"(() => {{
          const canvas={constructor};canvas.width=canvas.height=96;
          const ctx=canvas.getContext('2d');
          const caught=f=>{{try{{f();return 'ok';}}catch(e){{return e.name;}}}};
          {script}
        }})()"#
            ))
            .unwrap();
        assert_eq!(result, expected, "{constructor}: {script}");
    }
}

#[test]
fn canvas_2d_members_check_their_own_interface_before_converting_arguments() {
    let mut vm = new_storage_html_test_vm("https://canvas-2d-receivers.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const on = child.CanvasRenderingContext2D.prototype;
  const off = child.OffscreenCanvasRenderingContext2D.prototype;
  for (const [canvas, own, other] of [
    [document.createElement('canvas'), on, off],
    [new OffscreenCanvas(2, 2), off, on],
  ]) {
    const ctx = canvas.getContext('2d');
    Object.setPrototypeOf(ctx, null);
    const alpha = Object.getOwnPropertyDescriptor(own, 'globalAlpha');
    alpha.set.call(ctx, 0.25);
    own.beginPath.call(ctx);
    if (alpha.get.call(ctx) !== 0.25 ||
        Object.getOwnPropertyDescriptor(own, 'canvas').get.call(ctx) !== canvas) return 'own interface';

    Object.setPrototypeOf(ctx, other);
    let conversions = 0;
    const arg = {[Symbol.toPrimitive]() { ++conversions; return 1; }};
    for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(other))) {
      if (name === 'constructor' || !Object.hasOwn(own, name)) continue;
      for (const fn of [descriptor.value, descriptor.get, descriptor.set]) {
        if (typeof fn !== 'function') continue;
        let error;
        try { Reflect.apply(fn, ctx, Array(fn.length).fill(arg)); }
        catch (caught) { error = caught; }
        if (!(error instanceof child.TypeError) || conversions !== 0) return other.constructor.name + '.' + fn.name;
      }
    }
    if (alpha.get.call(ctx) !== 0.25) return 'changed state';
  }
  return 'ok';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn clip_converts_fill_rules_and_rejects_bad_path_arguments_in_order() {
    let mut vm = new_storage_html_test_vm("https://canvas-clip-overloads.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
                const ctx = canvas.getContext('2d');
                const path = new Path2D();
                let reads = 0;
                const rule = {toString() { ++reads; return 'evenodd'; }};
                for (const args of [[], [undefined], ['nonzero'], [rule], [path], [path, rule]])
                    if (ctx.clip(...args) !== undefined) return 'return value';
                if (reads !== 2) return 'rule conversion';
                for (const args of [['wrong'], [path, 'wrong'], [{}, rule], ['evenodd', rule]]) {
                    try { ctx.clip(...args); return 'accepted invalid input'; }
                    catch (e) { if (!(e instanceof TypeError)) return e.name; }
                }
                if (reads !== 2) return 'converted rule before validating path';
                const sentinel = {};
                try { ctx.clip(path, {toString() { throw sentinel; }}); return 'missing exception'; }
                catch (e) { if (e !== sentinel) return 'unexpected exception'; }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_line_width_and_miter_limit_ignore_nonpositive_or_nonfinite_values() {
    check(
        r#"
      ctx.lineWidth=8;ctx.miterLimit=7;
      for(const n of [0,-0,-1,NaN,Infinity,-Infinity]) {
        ctx.lineWidth=n;ctx.miterLimit=n;
        if(ctx.lineWidth!==8||ctx.miterLimit!==7)throw Error('invalid setter changed state');
      }
      ctx.lineWidth={valueOf(){return 0;}};ctx.miterLimit='0';
      return JSON.stringify([ctx.lineWidth,ctx.miterLimit]);
    "#,
        "[8,7]",
    );
}

#[test]
fn solid_rectangles_overwrite_only_fully_covered_pixels() {
    check(
        r#"
        const pixel = (x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data).join();
        ctx.fillRect(0, 0, 6, 4);
        ctx.beginPath();
        ctx.rect(4, 3, 1, 1);
        ctx.setTransform(-2, 0, 0, 1, 3, 1);
        ctx.fillStyle = '#1248af';
        ctx.fillRect(2, 2, -2, -2);
        ctx.resetTransform();
        if (pixel(0, 1) !== '18,72,175,255' || pixel(2, 2) !== pixel(0, 1)) return 'fill';
        if (pixel(3, 2) !== '0,0,0,255' || pixel(1, 3) !== pixel(3, 2)) return 'bounds';
        ctx.fillStyle = '#fff';
        ctx.fill();
        if (pixel(4, 3) !== '255,255,255,255' || pixel(0, 1) !== '18,72,175,255') return 'path';
        ctx.fillRect(5.5, 0, 1, 1);
        ctx.globalAlpha = 0.5;
        ctx.fillRect(5, 1, 1, 1);
        for (const y of [0, 1]) {
            const [r, g, b, a] = ctx.getImageData(5, y, 1, 1).data;
            if (r < 127 || r > 128 || g !== r || b !== r || a !== 255) return 'coverage';
        }
        ctx.globalAlpha = 1;
        ctx.globalCompositeOperation = 'copy';
        ctx.fillRect(0, 0, 1, 1);
        return pixel(0, 0) === '255,255,255,255' && pixel(1, 1) === '0,0,0,0' ? 'ok' : 'copy';
        "#,
        "ok",
    );
}

#[test]
fn round_rect_prefers_iterable_radii_over_a_point_dictionary() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-roundrect-iterable.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const path = new Path2D();
  let count = 0;
  path.roundRect(0, 0, 20, 20, {
    get x() { throw Error('point conversion'); },
    get y() { throw Error('point conversion'); },
    *[Symbol.iterator]() {
      ++count;
      yield 10;
      yield 0;
      yield 0;
      yield 0;
    }
  });
  const corners = [[1, 1], [19, 1], [19, 19], [1, 19]];
  return [count, ...corners.map(([x, y]) => ctx.isPointInPath(path, x, y))].join('|');
})()
"#,
        )
        .expect("choose iterable roundRect radii before point dictionary conversion");
    assert_eq!(result, "1|false|true|true|true");
}

#[test]
fn canvas_transform_dictionary_and_dommatrix_overloads_record_the_same_geometry() {
    for init in [
        "{e:20}",
        "{m41:20}",
        "{a:1,m11:1,e:20,m41:20}",
        "new DOMMatrix([1,0,0,1,20,0])",
    ] {
        canvas_pixels(
            &format!("ctx.setTransform({init});ctx.rect(0,0,10,10);ctx.fill();"),
            &[(5, 5), (25, 5)],
            &[0, 255],
        );
    }
}

#[test]
fn canvas_set_transform_default_dictionary_resets_to_identity() {
    for init in ["", "undefined", "null", "{}"] {
        canvas_pixels(
            &format!(
                "ctx.translate(20,0);ctx.setTransform({init});ctx.rect(0,0,10,10);ctx.fill();"
            ),
            &[(5, 5), (25, 5)],
            &[255, 0],
        );
    }
    check(
        "return JSON.stringify([ctx.setTransform.length,ctx.transform.length]);",
        "[0,6]",
    );
}

#[test]
fn canvas_transform_dictionary_rejects_each_inconsistent_alias_atomically() {
    check(
        r#"
      ctx.translate(20,0);
      const results=[];
      for(const [a,b] of [['a','m11'],['b','m12'],['c','m21'],['d','m22'],['e','m41'],['f','m42']]) {
        results.push(caught(()=>ctx.setTransform({[a]:1,[b]:2})));
      }
      ctx.rect(0,0,10,10);ctx.fill();
      results.push(ctx.getImageData(25,5,1,1).data[3],ctx.getImageData(5,5,1,1).data[3]);
      return JSON.stringify(results);
    "#,
        r#"["TypeError","TypeError","TypeError","TypeError","TypeError","TypeError",255,0]"#,
    );
}

#[test]
fn repeated_html_canvas_context_requests_still_convert_object_options() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-reuse-2d-options.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const context = canvas.getContext('2d');
  const log = [];
  const marker = {};
  const reused = canvas.getContext('2d', {
    get willReadFrequently() { log.push('read'); return true; },
  });
  try { canvas.getContext('2d', { get alpha() { throw marker; } }); }
  catch (error) { log.push(error === marker); }
  try { canvas.getContext('2d', { colorSpace: 'bogus' }); }
  catch (error) { log.push(error.name); }
  return [
    ...log, reused === context, canvas.getContext('2d') === context,
    context.getContextAttributes().willReadFrequently,
  ].join('|');
})()
"#,
        )
        .expect("convert 2D options before reusing a canvas context");
    assert_eq!(result, "read|true|TypeError|true|true|false");
}

#[test]
fn resizing_resets_the_same_2d_context_for_both_canvas_types() {
    check(
        r#"
        const fake = canvas.__moliCanvas2DContext = {};
        ctx.fillStyle = '#0F0';
        ctx.fillRect(0, 0, 1, 1);
        if (ctx.getImageData(0, 0, 1, 1).data[1] !== 255) return 'draw';
        canvas.width = 4;
        if (canvas.getContext('2d') !== ctx || ctx.canvas !== canvas) return 'identity';
        if (canvas.getContext('webgl') !== null) return 'mode';
        if (canvas.__moliCanvas2DContext !== fake) return 'expando';
        if (ctx.fillStyle !== '#000000') return 'color';
        if (ctx.getImageData(0, 0, 1, 1).data[3] !== 0) return 'pixels';
        return 'ok';
        "#,
        "ok",
    );
}

#[test]
fn canvas_context_identity_ignores_expandos_and_nested_acquisition() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const c = document.createElement('canvas');
        c.__moliCanvasContextKind = '2d';
        const fake = c.__moliCanvasContext2D = {};
        let inner;
        const outer = c.getContext('2d', {get alpha() { inner = c.getContext('2d'); return true; }});
        if (!inner || inner !== outer || inner === fake || inner.canvas !== c) return 'identity';
        if (c.__moliCanvasContext2D !== fake) return 'expando';
        if (c.getContext('2d') !== inner || c.getContext('webgl') !== null) return 'mode';
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_transform_dictionary_reads_members_in_webidl_order() {
    check(
        r#"
      const names=['a','b','c','d','e','f','m11','m12','m21','m22','m41','m42'];
      const order=[],init={};
      for(const name of names)Object.defineProperty(init,name,{get(){order.push(name);return undefined;}});
      ctx.setTransform(init);
      return JSON.stringify(order);
    "#,
        r#"["a","b","c","d","e","f","m11","m12","m21","m22","m41","m42"]"#,
    );
}

#[test]
fn canvas_gradient_color_stop_conversion_precedes_range_validation() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-gradient-color-stop-conversion-precedes.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const ctx = document.createElement("canvas").getContext("2d");
                for (const gradient of [ctx.createLinearGradient(0, 0, 4, 0),
                                        ctx.createRadialGradient(0, 0, 1, 0, 0, 4)]) {
                    const sentinel = {};
                    let reads = 0;
                    const color = {toString() { reads++; throw sentinel; }};
                    check(caught(() => gradient.addColorStop(Infinity, color)) instanceof TypeError,
                          "nonfinite offset");
                    check(reads === 0, "color skipped");
                    check(caught(() => gradient.addColorStop(2, color)) === sentinel && reads === 1,
                          "color converted before checking the range");
                    check(caught(() => gradient.addColorStop(2, "red"))?.name === "IndexSizeError", "offset");
                    check(caught(() => gradient.addColorStop(0, "bad color"))?.name === "SyntaxError", "color");
                    gradient.addColorStop(0, "red");
                    gradient.addColorStop(1, "blue");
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
fn canvas_and_svg_share_affine_defaults_and_alias_validation() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const ctx = document.createElement('canvas').getContext('2d');
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        const tx = svg.createSVGTransform();
        const init = {a: 2, m11: 2, m12: 3, e: 5, m42: 7};
        ctx.setTransform(init);
        tx.setMatrix(init);
        const read = m => [m.a, m.b, m.c, m.d, m.e, m.f].join();
        const expected = '2,3,0,1,5,7';
        for (const set of [x => ctx.setTransform(x), x => tx.setMatrix(x)]) {
            try { set({e: 2, m41: 9}); return 'accepted conflict'; }
            catch (e) { if (!(e instanceof TypeError)) return 'error'; }
        }
        return read(ctx.getTransform()) === expected && read(tx.matrix) === expected ? 'ok' : 'matrix';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_transform_dictionary_getter_exception_preserves_current_transform() {
    check(
        r#"
      ctx.translate(20,0);
      let message;
      try{ctx.setTransform({a:2,get e(){throw Error('dictionary failed');}});}catch(e){message=e.message;}
      ctx.rect(0,0,10,10);ctx.fill();
      return JSON.stringify([message,ctx.getImageData(25,5,1,1).data[3],ctx.getImageData(5,5,1,1).data[3]]);
    "#,
        r#"["dictionary failed",255,0]"#,
    );
}

#[test]
fn canvas_transform_nonfinite_values_are_ignored_after_alias_validation() {
    check(
        r#"
      ctx.translate(20,0);
      const results=[caught(()=>ctx.setTransform({a:NaN,m11:NaN})),caught(()=>ctx.setTransform({b:0,m12:-0}))];
      ctx.translate(20,0);
      ctx.setTransform(Infinity,0,0,1,0,0);ctx.transform(1,0,0,NaN,0,0);
      ctx.rotate(NaN);ctx.scale(Infinity,1);ctx.translate(0,Infinity);
      ctx.rect(0,0,10,10);ctx.fill();
      results.push(ctx.getImageData(25,5,1,1).data[3],ctx.getImageData(5,5,1,1).data[3]);
      return JSON.stringify(results);
    "#,
        r#"["ok","ok",255,0]"#,
    );
}

#[test]
fn canvas_transform_overloads_reject_invalid_arity_and_primitives() {
    check(
        r#"
      return JSON.stringify([
        caught(()=>ctx.setTransform(1)),caught(()=>ctx.setTransform('matrix(1,0,0,1,0,0)')),
        caught(()=>ctx.setTransform(1,0)),caught(()=>ctx.setTransform(1,0,0,1,0)),
        caught(()=>ctx.transform()),caught(()=>ctx.setTransform(1,0,0,1,0,0))
      ]);
    "#,
        r#"["TypeError","TypeError","TypeError","TypeError","TypeError","ok"]"#,
    );
}

#[cfg(feature = "webgpu")]
#[test]
fn offscreen_canvas_transfer_keeps_event_listeners_on_the_sender() {
    let mut vm = new_parsed_test_vm(
        "https://offscreen-canvas-transfer-keeps-event.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const sender = new OffscreenCanvas(3, 2);
  const log = [];
  sender.oncontextlost = e => log.push(e.target === sender ? 'handler' : 'wrong');
  sender.addEventListener('contextlost', () => log.push('listener'));
  const receiver = structuredClone(sender, {transfer: [sender]});
  if (receiver.oncontextlost !== null) return 'inherited handler';
  receiver.addEventListener('contextlost', e => {
    log.push(e.target === receiver ? 'receiver' : 'wrong');
  });
  receiver.dispatchEvent(new Event('contextlost'));
  sender.dispatchEvent(new Event('contextlost'));
  return log.join('|');
})()
"#,
        )
        .expect("keep context event listeners local to each transfer endpoint");
    assert_eq!(result, "receiver|handler|listener");
}

#[cfg(feature = "webgpu")]
#[test]
fn offscreen_canvas_transfer_failure_keeps_the_sender_usable() {
    let mut vm = new_parsed_test_vm(
        "https://offscreen-canvas-transfer-failure-keeps-the.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const canvas = new OffscreenCanvas(3, 2);
                const sentinel = {};
                let reads = 0;
                const message = {canvas, get value() { reads++; throw sentinel; }};
                const duplicate = caught(() => structuredClone(message, {transfer: [canvas, canvas]}));
                check(duplicate?.name === "DataCloneError" && !reads, "duplicate list before message");
                const error = caught(() => structuredClone(message, {transfer: [canvas]}));
                check(error === sentinel && reads === 1 && canvas.width === 3, "serialization failure");
                const received = structuredClone(canvas, {transfer: [canvas]});
                check(received.width === 3 && received.height === 2 && canvas.width === 0, "successful transfer");
                check(received.getContext("2d").canvas === received, "receiver usable");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn canvas_transfer_checks_the_mode_after_argument_conversion() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const c = document.createElement('canvas');
        c.width = 32;
        let owner;
        function transferred(action) {
            try { action(); }
            catch (e) { if (e.name === 'InvalidStateError') return; throw e; }
            throw new Error('placeholder retained control');
        }
        transferred(() => c.getContext('2d', {
            get alpha() { owner = c.transferControlToOffscreen(); return true; }
        }));
        if (!owner || owner.width !== 32) return 'owner';
        transferred(() => c.transferControlToOffscreen());
        transferred(() => c.getContext('unsupported'));
        transferred(() => { c.width = 12; });
        transferred(() => { c.height = 14; });
        if (c.width !== 32 || c.height !== 150) return 'mutated';
        const sentinel = {};
        try { c.getContext({toString() { throw sentinel; }}); return 'conversion'; }
        catch (e) { if (e !== sentinel) throw e; }
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_arc_argument_validation_ignores_nonfinite_before_negative_radius() {
    check(
        r#"
      return JSON.stringify([
        caught(()=>ctx.arc(NaN,0,-1,0,1)),caught(()=>ctx.arc(0,0,-1,0,1)),
        caught(()=>ctx.ellipse(0,0,-1,2,Infinity,0,1)),caught(()=>ctx.ellipse(0,0,-1,2,0,0,1)),
        caught(()=>ctx.arcTo(0,0,NaN,1,-1)),caught(()=>ctx.arcTo(0,0,1,1,-1))
      ]);
    "#,
        r#"["ok","IndexSizeError","ok","IndexSizeError","ok","IndexSizeError"]"#,
    );
}

#[test]
fn canvas_hex_alpha_is_accepted_and_preserved_for_fill_and_stroke() {
    for color in ["#0f08", "#00ff0088", "#0F08", "rgba(0,255,0,0.533)"] {
        check(
            &format!(
                r#"
          ctx.fillStyle='{color}';ctx.strokeStyle='{color}';
          ctx.rect(0,0,10,10);ctx.fill();ctx.beginPath();
          ctx.lineWidth=2;ctx.moveTo(20,20);ctx.lineTo(40,20);ctx.stroke();
          return JSON.stringify([Array.from(ctx.getImageData(5,5,1,1).data),Array.from(ctx.getImageData(25,20,1,1).data)]);
        "#
            ),
            "[[0,255,0,136],[0,255,0,136]]",
        );
    }
}

#[test]
fn clear_rect_generated_bindings_validate_native_receivers_before_all_conversions() {
    let mut vm = new_storage_html_test_vm("https://clear-rect-webidl.test/");
    assert_eq!(vm.eval(r#"(() => {
        document.body.innerHTML='<iframe></iframe>';
        const other=document.querySelector('iframe').contentWindow;
        const contexts=[document.createElement('canvas').getContext('2d'),new OffscreenCanvas(2,2).getContext('2d')];
        const assert=(ok,label)=>{if(!ok)throw Error(label)};
        for(const context of contexts) {
            context.canvas.width=2;context.canvas.height=2;
            context.fillStyle='#ff0000';context.fillRect(0,0,2,2);
            const pixels=()=>Array.from(context.getImageData(0,0,2,2).data).join();
            const before=pixels();
            for(const realm of [window,other]) {
                const P=context instanceof OffscreenCanvasRenderingContext2D?realm.OffscreenCanvasRenderingContext2D.prototype:realm.CanvasRenderingContext2D.prototype;
                const clear=P.clearRect;
                const revoked=Proxy.revocable(context,{});revoked.revoke();
                let traps=0,conversions=0;
                const proxy=new Proxy(context,{get(){traps++;throw Error('trap')},getPrototypeOf(){traps++;throw Error('trap')}});
                const number={valueOf(){conversions++;return 0}};
                for(const receiver of [{},Object.create(context),proxy,revoked.proxy]) {
                    let error;try{clear.call(receiver,number,number,number,number)}catch(caught){error=caught}
                    assert(error instanceof realm.TypeError&&traps===0&&conversions===0,'brand before conversion in callee realm');
                }
                for(const args of [[],[0],[0,0],[0,0,1],[Symbol(),0,1,1]]) {
                    let error;try{Reflect.apply(clear,context,args)}catch(caught){error=caught}
                    assert(error instanceof realm.TypeError,'required arguments and number conversion');
                }
                const order=[],marker={};
                let error;try{clear.call(context,{valueOf(){order.push('x');return NaN}},
                    {valueOf(){order.push('y');return 0}},
                    {valueOf(){order.push('width');throw marker}},
                    {valueOf(){order.push('height');return 1}})}catch(caught){error=caught}
                assert(error===marker&&order.join()==='x,y,width','convert all arguments before finite-coordinate checks');
                clear.call(context,NaN,0,1,1);clear.call(context,0,Infinity,1,1);
                assert(pixels()===before,'rejection and nonfinite arguments leave pixels unchanged');
            }
            context.clearRect(0,0,1,1);
            assert(Array.from(context.getImageData(0,0,1,1).data).every(value=>value===0),'valid clear');
            assert(context.getImageData(1,1,1,1).data[3]===255,'unaffected pixels');
        }
        return true;
    })()"#).unwrap(), "true");
}

#[test]
fn borrowed_canvas_exports_follow_the_original_bitmap() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const source = document.createElement('canvas');
        source.width = 2;
        source.height = 2;
        source.getContext('2d').fillRect(0, 0, 1, 1);
        const proto = Object.getPrototypeOf(source);
        const url = source.toDataURL();
        if (!url.startsWith('data:image/png') || proto.toDataURL.call(source) !== url) return 'bitmap';
        const sentinel = {};
        try { proto.toBlob.call(source, () => {}, {toString() { throw sentinel; }}); return 'coercion'; }
        catch (e) { if (e !== sentinel) throw e; }
        source.width = 0;
        if (proto.toDataURL.call(source) !== 'data:,') return 'resize';
        return 'ok';
    })()"#)
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_text_validates_width_after_converting_every_argument() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-width.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 32)]) {
                const ctx = canvas.getContext('2d');
                for (const op of ['fillText', 'strokeText']) {
                    for (const maxWidth of [0, -1, NaN, Infinity, -Infinity]) {
                        ctx[op]('M', 2, 20, maxWidth);
                    }
                    ctx[op]('M', NaN, 20);
                    ctx[op]('M', 2, NaN);
                    const pixels = () => ctx.getImageData(0, 0, 48, 32).data.some(value => value);
                    if (pixels()) return op + ' invalid dimension';
                    const marker = {};
                    try {
                        ctx[op]('M', NaN, 20, {valueOf() { throw marker; }});
                        return 'skipped conversion';
                    } catch (e) {
                        if (e !== marker) return 'conversion identity';
                    }
                    ctx[op]('M', 2, 20);
                    if (!pixels()) return op + ' default width';
                    ctx.clearRect(0, 0, 48, 32);
                }
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn nonfinite_hit_coordinates_do_not_skip_fill_rule_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-hit-nonfinite-arguments.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = new OffscreenCanvas(8, 8).getContext('2d');
  const prefix = [[], [new Path2D()]];
  const marker = {};
  for (const args of prefix) {
    const order = [];
    const x = {valueOf() { order.push('x'); return Infinity; }};
    const y = {valueOf() { order.push('y'); return 3; }};
    const rule = {toString() { order.push('rule'); throw marker; }};
    try {
      ctx.isPointInPath(...args, x, y, rule);
      return 'ignored exception';
    } catch (e) {
      if (e !== marker || order.join() !== 'x,y,rule') return 'conversion';
    }
    try {
      ctx.isPointInPath(...args, NaN, 4, 'invalid');
      return 'accepted rule';
    } catch (e) {
      if (!(e instanceof TypeError)) return e.name;
    }
    if (ctx.isPointInPath(...args, NaN, 4, 'evenodd')) return 'unexpected hit';
  }
  return 'ok';
})()
"#,
        )
        .expect("validate the fill rule even when a hit coordinate is nonfinite");
    assert_eq!(result, "ok");
}

#[test]
fn linear_gradient_rejects_nonfinite_coordinates_in_order() {
    let mut vm = new_storage_html_test_vm("https://linear-gradient-coordinates.test/");
    let result = vm.eval(r#"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
                const ctx = canvas.getContext('2d');
                for (const bad of [NaN, Infinity, -Infinity]) {
                    for (let index = 0; index < 4; index++) {
                        const visits = [];
                        const args = [0, 1, 2, 3].map(i => ({
                            valueOf() { visits.push(i); return i === index ? bad : i; }
                        }));
                        try {
                            ctx.createLinearGradient(...args);
                            return 'accepted ' + bad + ' at ' + index;
                        } catch (e) {
                            if (!(e instanceof TypeError)) return e.name + ' at ' + index;
                        }
                        if (visits.join() !== [0, 1, 2, 3].slice(0, index + 1).join()) {
                            return 'converted ' + visits + ' at ' + index;
                        }
                    }
                }
                if (!(ctx.createLinearGradient(0, 0, 1, 1) instanceof CanvasGradient)) return 'valid';
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn draw_image_reads_resized_source_after_all_coordinate_conversions() {
    let mut vm = new_storage_html_test_vm("https://draw-image-resize.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const ctx = canvas.getContext('2d');
              const source = document.createElement('canvas');
              source.width = source.height = 1;
              const s = source.getContext('2d');
              let calls = 0;
              const x = {valueOf() { calls++; source.width = 2; s.fillStyle = 'blue'; s.fillRect(0, 0, 2, 1); return 0; }};
              for (const tail of [[0], [0, 2, 1], [0, 2, 1, 0, 0, 2, 1]]) {
                source.width = 1;
                s.fillStyle = 'red';
                s.fillRect(0, 0, 1, 1);
                ctx.clearRect(0, 0, 2, 1);
                ctx.drawImage(source, x, ...tail);
                const bytes = ctx.getImageData(0, 0, 2, 1).data;
                if (bytes[2] !== 255 || bytes[6] !== 255) return 'stale pixels';
              }
              if (calls !== 3) return 'count';
              for (const n of [1, 2, 4, 6, 7, 8]) {
                try { ctx.drawImage(source, ...Array(n - 1).fill(x)); return 'arity'; }
                catch (e) { if (!(e instanceof TypeError) || calls !== 3) return 'converted'; }
              }
              try { ctx.drawImage({}, x, 0); return 'source'; }
              catch (e) { if (!(e instanceof TypeError) || calls !== 3) return 'brand'; }
              const sentinel = {};
              try { ctx.drawImage(source, {valueOf() {throw sentinel;}}, x); return 'swallowed'; }
              catch (e) { if (e !== sentinel || calls !== 3) return 'error'; }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn draw_image_negative_extents_preserve_corner_order() {
    let mut vm = new_storage_html_test_vm("https://draw-image-negative-extents.test/");
    let result = vm.eval(r##"
        (() => {
            const source = document.createElement('canvas');
            source.width = source.height = 2;
            const s = source.getContext('2d');
            const pixels = new ImageData(new Uint8ClampedArray([
                255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,0,255
            ]),2,2);
            s.putImageData(pixels,0,0);
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 2;
            const ctx = canvas.getContext('2d');
            const seen = [];
            for (const args of [[2,2,-2,-2],[2,2,-2,-2,0,0,2,2],[0,2,2,-2,2,0,-2,2],[2,0,-2,2,0,2,2,-2]]) {
                ctx.clearRect(0,0,2,2);
                ctx.drawImage(source,...args);
                seen.push(ctx.getImageData(0,0,2,2).data.join() === pixels.data.join());
            }
            return seen.every(Boolean) ? 'ok' : seen.join();
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn stroke_rect_validates_the_whole_rectangle_before_painting() {
    let mut vm = new_storage_html_test_vm("https://canvas-stroke-rect-input.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(8, 8)]) {
                const ctx = canvas.getContext('2d');
                ctx.rect(0, 0, 1, 1);
                const marker = {};
                let reads = 0;
                const value = {valueOf() { reads++; return 2; }};
                for (const args of [[value], [value, 1], [value, 1, 3]]) {
                    try { ctx.strokeRect(...args); return 'arity'; }
                    catch (e) { if (!(e instanceof TypeError) || reads) return 'premature conversion'; }
                }
                try {
                    ctx.strokeRect(NaN, value, value, {valueOf() { throw marker; }});
                    return 'ignored exception';
                } catch (e) {
                    if (e !== marker || reads !== 2) return 'order';
                }
                ctx.strokeRect(1, 1, Infinity, 4);
                if (ctx.getImageData(0, 0, 8, 8).data.some(Boolean)) return 'partial draw';
                ctx.lineWidth = 2;
                ctx.strokeRect(2, 2, 4, 4);
                ctx.fill();
                const alpha = (x, y) => ctx.getImageData(x, y, 1, 1).data[3];
                if (!alpha(0, 0) || !alpha(2, 2) || alpha(4, 4)) return 'path or pixels';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn image_data_distinguishes_invalid_pixel_counts_from_dimension_mismatches() {
    let mut vm = new_storage_page_task_executor_test_vm("https://image-imagebad.test/");
    let result = vm
        .eval(
            r#"
document.body.innerHTML = '<iframe id=child></iframe>';
(() => {
  const child = document.getElementById('child').contentWindow;
  for (const owner of [window, child]) for (const callee of [window, child]) {
    for (const [length, width, height, expected] of [
      [0, 1, 1, 'InvalidStateError'], [3, 1, 1, 'InvalidStateError'], [5, 1, 1, 'InvalidStateError'],
      [8, 0, undefined, 'IndexSizeError'], [8, 3, undefined, 'IndexSizeError'],
      [8, 2, 2, 'IndexSizeError'], [8, 1, 1, 'IndexSizeError'],
    ]) {
      const view = new owner.Uint8ClampedArray(length);
      let error;
      try { new callee.ImageData(view, width, height); } catch (e) { error = e; }
      if (!(error instanceof callee.DOMException) || error.name !== expected)
        throw Error([length, width, height, error].join());
    }
  }
  return true;
})()
"#,
        )
        .expect("image data distinguishes invalid pixel counts from dimension mismatches");
    assert_eq!(result, "true");
}

#[test]
fn put_image_data_targets_the_bitmap_created_during_coordinate_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://put-image-data-targets-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 1;
  const ctx = canvas.getContext('2d');
  ctx.fillRect(0, 0, 1, 1);
  const source = ctx.createImageData(2, 1);
  source.data.set([1, 2, 3, 255, 5, 6, 7, 255]);
  const offset = {valueOf() { canvas.width = 3; return 1; }};
  ctx.putImageData(source, offset, 0, 1, 0, 1, 1);
  return ctx.getImageData(0, 0, 3, 1).data.join(',');
})()
"#,
        )
        .expect("resolve the putImageData bitmap after coordinate conversion");
    assert_eq!(result, "0,0,0,0,0,0,0,0,5,6,7,255");
}

#[test]
fn put_image_data_checks_overload_and_image_before_coordinate_conversions() {
    let mut vm = new_storage_html_test_vm("https://put-image-data-arguments.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const ctx = canvas.getContext('2d');
              for (const length of [4, 5, 6]) {
                const source = new ImageData(1, 1);
                const dx = {valueOf() { throw new Error('converted'); }};
                try {
                  ctx.putImageData(source, dx, ...Array(length - 2).fill(0));
                  return 'arity';
                } catch (e) {
                  if (!(e instanceof TypeError)) return 'early conversion';
                }
              }
              for (const tail of [[], [0, 0, 1, 1]]) {
                let calls = 0;
                const dx = {valueOf() { calls++; return 0; }};
                const fake = Object.create(ImageData.prototype);
                try {
                  ctx.putImageData(fake, dx, 0, ...tail);
                  return 'accepted';
                } catch (e) {
                  if (!(e instanceof TypeError) || calls) return 'conversion';
                }
                const source = new ImageData(new Uint8ClampedArray([3, 5, 7, 255]), 1, 1);
                ctx.putImageData(source, dx, 0, ...tail);
                if (calls !== 1 || ctx.getImageData(0, 0, 1, 1).data[0] !== 3) return 'pixel';
              }
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn image_data_preserves_foreign_pixel_subviews_and_their_offsets() {
    let mut vm = new_storage_page_task_executor_test_vm("https://image-imagedata.test/");
    let result = vm
        .eval(
            r#"
document.body.innerHTML = '<iframe id=child></iframe>';
(() => {
  const child = document.getElementById('child').contentWindow;
  for (const owner of [window, child]) for (const realm of [window, child]) {
    const storage = new owner.Uint8ClampedArray(16);
    const view = storage.subarray(4, 12);
    view.set([1, 2, 3, 4, 5, 6, 7, 8]);
    for (const args of [[view, 1], [view, 2, 1]]) {
      const image = new realm.ImageData(...args);
      if (image.data !== view || image.width !== args[1] || image.height !== 2 / args[1] ||
          !(image instanceof realm.ImageData)) throw Error('subview identity');
      image.data[0] = 33;
      if (storage[4] !== 33 || storage[0] !== 0 || storage[12] !== 0) throw Error('write offset');
      storage[4] = 1;
      if (image.data[0] !== 1) throw Error('read offset');
    }
  }
  return true;
})()
"#,
        )
        .expect("image data preserves foreign pixel subviews and their offsets");
    assert_eq!(result, "true");
}
