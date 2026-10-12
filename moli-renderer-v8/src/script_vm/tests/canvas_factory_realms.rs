use super::*;

#[test]
fn borrowed_hit_queries_use_the_foreign_context_and_the_callee_error_realm() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-cross-realm-path-hit.test/base.html",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const other = document.querySelector('iframe').contentWindow;
  const hit = other.CanvasRenderingContext2D.prototype.isPointInPath;
  const ctx = document.createElement('canvas').getContext('2d');
  const path = new other.Path2D();
  path.rect(0, 0, 4, 4);
  ctx.translate(10, 0);
  if (!hit.call(ctx, path, 11, 1) || hit.call(ctx, path, 1, 1)) return 'transform';
  let reads = 0;
  const x = {valueOf() { ++reads; return 11; }};
  for (const receiver of [{}, ctx]) {
    try {
      hit.call(receiver, path, x, 1, 'bad');
      return 'accepted';
    } catch (error) {
      if (!(error instanceof other.TypeError) || error instanceof TypeError) return 'realm';
    }
    if (reads !== Number(receiver === ctx)) return 'receiver';
  }
  return 'ok';
})()
"#,
        )
        .expect("exercise borrowed hit queries with a foreign Path2D");
    assert_eq!(result, "ok");
}

#[test]
fn canvas_factories_keep_the_canvas_realm_across_borrowed_calls_and_adoption() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(vm.eval(r#"(() => {
        const assert = (ok,label) => {if (!ok) throw Error(label)};
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const [owner,caller] of [[window,child],[child,window]]) {
            const canvas = owner.document.createElement('canvas');
            caller.document.body.appendChild(canvas);
            const context = caller.HTMLCanvasElement.prototype.getContext.call(canvas,'2d');
            assert(Object.getPrototypeOf(context) === owner.CanvasRenderingContext2D.prototype,'context realm');
            assert(owner.HTMLCanvasElement.prototype.getContext.call(canvas,'2d') === context,'context identity');
            const created = caller.CanvasRenderingContext2D.prototype.createImageData.call(context,1,1);
            const read = caller.CanvasRenderingContext2D.prototype.getImageData.call(context,0,0,1,1);
            for (const data of [created,read]) {
                assert(Object.getPrototypeOf(data) === owner.ImageData.prototype,'ImageData realm');
                assert(Object.getPrototypeOf(data.data) === owner.Uint8ClampedArray.prototype,'pixel array realm');
                assert(data.width === 1 && data.height === 1 && data.data.length === 4,'pixel dimensions');
            }
            const metrics = caller.CanvasRenderingContext2D.prototype.measureText.call(context,'test');
            assert(Object.getPrototypeOf(metrics) === owner.TextMetrics.prototype,'TextMetrics realm');
        }
        return true;
    })()"#).unwrap(),"true");
}

#[test]
fn cloned_image_data_shares_object_references_but_owns_its_pixel_copy() {
    let mut vm = new_parsed_test_vm(
        "https://imagedata-clone-pixel-alias.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const pixels = new Uint8ClampedArray([1, 2, 3, 255]);
  const image = new ImageData(pixels, 1);
  const copy = structuredClone({ image, same: image, pixels });
  copy.image.data[0] = 7;
  // ImageData sub-serializes its data in the same clone graph as pixels.
  return [
    copy.same === copy.image, copy.image !== image, copy.image.data === copy.pixels,
    copy.pixels.buffer !== pixels.buffer,
    copy.pixels[0], image.data[0], copy.same.data[0],
  ].join('|');
})()
"#,
        )
        .expect("preserve the shared pixel view within the clone and isolate the original");
    assert_eq!(result, "true|true|true|true|7|1|7");
}

#[test]
fn canvas_create_image_data_uses_native_metadata_after_detachment() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-create-image-data-uses-native.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const ctx = document.createElement("canvas").getContext("2d");
                for (const detach of [false, true]) {
                    const source = new ImageData(2, 1, {colorSpace: "srgb", pixelFormat: "rgba-unorm8"});
                    const pixels = source.data;
                    pixels.fill(123);
                    if (detach) {
                        structuredClone(pixels.buffer, {transfer: [pixels.buffer]});
                        check(pixels.byteLength === 0, "buffer detached");
                    } else {
                        for (const name of ["width", "height", "colorSpace", "pixelFormat", "data"]) {
                            Object.defineProperty(source, name, {get() { throw Error(name); }});
                        }
                    }
                    const image = ctx.createImageData(source);
                    check(image.width === 2 && image.height === 1, "source size");
                    check(image.colorSpace === "srgb" && image.pixelFormat === "rgba-unorm8", "settings");
                    check(image.data !== pixels && image.data.length === 8 && image.data.every(x => x === 0),
                          "fresh blank pixels");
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
fn canvas_2d_creation_uses_native_dimensions_without_author_getters() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-factory-realms.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
        const canvas=document.createElement('canvas');
        canvas.setAttribute('width','4');
        canvas.setAttribute('height','3');
        const reads=[];
        for(const name of ['width','height'])Object.defineProperty(canvas,name,{get(){
            reads.push(name);
            throw Error('author '+name+' getter');
        }});
        const context=canvas.getContext('2d');
        if(!(context instanceof CanvasRenderingContext2D))throw Error('context');
        if(context.canvas!==canvas || canvas.getContext('2d')!==context)throw Error('context identity');
        context.fillStyle='red';
        context.fillRect(3,2,1,1);
        if(String(context.getImageData(3,2,1,1).data)!=='255,0,0,255')throw Error('native bitmap dimensions');
        if(String(context.getImageData(4,3,1,1).data)!=='0,0,0,0')throw Error('outside native bitmap');
        return JSON.stringify(reads);
    })()"#
        )
        .unwrap(),
        "[]"
    );
}

#[test]
fn canvas_native_dimensions_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-canvas-native-dimensions-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["canvas", "width", "width", "12", "424", 300, 424], ["canvas", "height", "height", "69", "198", 150, 198]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn canvas_radial_gradient_checks_arity_before_converting_and_radii_after_converting() {
    let mut vm = new_storage_html_test_vm("https://radial-gradient-conversion.test/");
    let result = vm.eval(r##"
        (() => {
            const ctx = document.createElement('canvas').getContext('2d');
            const order = [];
            const marker = {};
            const arg = (id, value) => ({valueOf() {
                order.push(id);
                if (value === marker) throw marker;
                return value;
            }});
            try {
                ctx.createRadialGradient(arg(0, marker), 0, 0, 0, 0);
                return 'accepted too few arguments';
            } catch (error) {
                if (!(error instanceof TypeError) || order.length) return 'premature conversion';
            }
            try {
                ctx.createRadialGradient(arg(0, 0), arg(1, 0), arg(2, -1), arg(3, 0), arg(4, 0), arg(5, marker));
                return 'ignored exception';
            } catch (error) {
                if (error !== marker || order.join() !== '0,1,2,3,4,5') return 'conversion order';
            }
            try {
                ctx.createRadialGradient(0, 0, -1, 0, 0, 1);
                return 'accepted negative radius';
            } catch (error) {
                return error.name === 'IndexSizeError' ? 'ok' : error.name;
            }
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_gradient_factories_use_the_context_realm_after_adoption() {
    let mut vm = new_storage_html_test_vm("https://canvas-gradient-realm.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const frame = document.createElement('iframe');
            document.body.append(frame);
            const child = frame.contentWindow;
            for (const [owner, caller] of [[window, child], [child, window]]) {
                const canvas = owner.document.createElement('canvas');
                const ctx = canvas.getContext('2d');
                caller.document.body.append(canvas);
                const methods = caller.CanvasRenderingContext2D.prototype;
                const linear = methods.createLinearGradient.call(ctx, 0, 0, 10, 10);
                const radial = methods.createRadialGradient.call(ctx, 0, 0, 1, 0, 0, 5);
                for (const gradient of [linear, radial]) {
                    if (Object.getPrototypeOf(gradient) !== owner.CanvasGradient.prototype) {
                        return 'wrong gradient prototype';
                    }
                    gradient.addColorStop(0.5, 'red');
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
fn canvas_conic_gradients_convert_finite_arguments_in_order_and_use_the_owner_realm() {
    let mut vm = new_storage_html_test_vm("https://canvas-conic-factory.test/");
    let result = vm.eval(r#"
        (() => {
            const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
            for (const canvas of [child.document.createElement('canvas'), new child.OffscreenCanvas(2, 2)]) {
                const ctx = canvas.getContext('2d');
                const proto = canvas instanceof child.OffscreenCanvas
                    ? OffscreenCanvasRenderingContext2D.prototype
                    : CanvasRenderingContext2D.prototype;
                const create = proto.createConicGradient;
                const log = [];
                const number = value => ({valueOf() { log.push(value); return value; }});
                const gradient = create.call(ctx, number(-1), number(2), number(3));
                if (create.length !== 3 || log.join() !== '-1,2,3') return 'conversion';
                if (Object.getPrototypeOf(gradient) !== child.CanvasGradient.prototype) return 'realm';
                gradient.addColorStop(0.5, 'red');
                if (gradient === ctx.createConicGradient(-1, 2, 3)) return 'identity';
                for (const args of [[0, 0], [NaN, 0, 0], [0, Infinity, 0], [0, 0, -Infinity]]) {
                    try { create.apply(ctx, args); return 'accepted bad arguments'; }
                    catch (e) { if (!(e instanceof TypeError)) return 'wrong exception'; }
                }
                try { create.call({}, number(4), 0, 0); return 'receiver'; }
                catch (e) { if (!(e instanceof TypeError) || log.length !== 3) return 'receiver order'; }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_context_attributes_snapshot_the_first_successful_acquisition() {
    let mut vm = new_storage_html_test_vm("https://canvas-context-options.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
                const marker = {};
                try {
                    canvas.getContext('2d', {get willReadFrequently() { throw marker; }});
                    return 'did not convert';
                } catch (error) {
                    if (error !== marker) return 'conversion exception';
                }
                const ctx = canvas.getContext('2d', {willReadFrequently: true});
                const attrs = ctx.getContextAttributes();
                if (!attrs.alpha || attrs.colorSpace !== 'srgb' || attrs.desynchronized ||
                    !attrs.willReadFrequently) return 'acquired attributes';
                attrs.willReadFrequently = false;
                canvas.width = 3;
                if (canvas.getContext('2d', {willReadFrequently: false}) !== ctx)
                    return 'context identity';
                const again = ctx.getContextAttributes();
                if (again === attrs || !again.willReadFrequently) return 'private hint';
                try {
                    ctx.getContextAttributes.call({});
                    return 'receiver';
                } catch (error) {
                    if (!(error instanceof TypeError)) return 'receiver exception';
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
fn canvas_context_id_conversion_distinguishes_dom_strings_and_enums() {
    let mut vm = new_storage_html_test_vm("https://canvas-context-identifiers.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const offscreen = canvas instanceof OffscreenCanvas;
              for (const args of [[], [Symbol()], ['unrecognized'], [undefined], [null]]) {
                const shouldThrow = offscreen || !args.length || typeof args[0] === 'symbol';
                try {
                  if (canvas.getContext(...args) !== null || shouldThrow) return 'accepted';
                } catch (e) { if (!shouldThrow || !(e instanceof TypeError)) return 'error'; }
              }
              const sentinel = {};
              try {
                canvas.getContext({toString() { throw sentinel; }}, {get alpha() {throw 1;}});
                return 'swallowed';
              } catch (e) { if (e !== sentinel) return 'order'; }
              const ctx = canvas.getContext({toString() {return '2d';}});
              if (!ctx || ctx !== canvas.getContext('2d')) return 'state';
            }
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
