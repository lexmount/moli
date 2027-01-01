use super::*;

#[test]
fn draw_image_clips_the_destination_in_proportion_to_the_source() {
    let mut vm = new_parsed_test_vm(
        "https://draw-image-clips-the-destination.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 2;
  const src = canvas.getContext('2d');
  src.fillStyle = 'lime';
  src.fillRect(0, 0, 4, 2);
  const dst = document.createElement('canvas').getContext('2d');
  dst.fillStyle = 'red';
  dst.fillRect(0, 0, 12, 4);
  dst.imageSmoothingEnabled = false;
  dst.scale(2, 2);
  dst.drawImage(canvas, -2, 0, 4, 2, 0, 0, 4, 2);
  return [1, 5, 9].map(x => dst.getImageData(x, 1, 1, 1).data.join(',')).join('|');
})()
"#,
        )
        .expect("sample a partially clipped drawImage after scaling");
    assert_eq!(result, "255,0,0,255|0,255,0,255|255,0,0,255");
}

#[test]
fn canvas_fill_rect_observes_reentrant_composite_changes() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-fill-rect-observes-reentrant-composite.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                for (const canvas of [document.createElement("canvas"), new OffscreenCanvas(2, 2)]) {
                    const ctx = canvas.getContext("2d");
                    const pixel = () => ctx.getImageData(0, 0, 1, 1).data.join();
                    ctx.fillStyle = "red";
                    ctx.fillRect(0, 0, 1, 1);
                    const sentinel = {};
                    const error = caught(() => ctx.fillRect(
                        {valueOf() { ctx.globalCompositeOperation = "clear"; return 0; }},
                        {valueOf() { throw sentinel; }}, 1, 1));
                    check(error === sentinel && pixel() === "255,0,0,255", "no composition on error");
                    ctx.globalCompositeOperation = "source-over";
                    ctx.fillRect({valueOf() {
                        ctx.globalCompositeOperation = "copy";
                        ctx.globalAlpha = 0;
                        Object.defineProperty(ctx, "globalCompositeOperation", {get() { throw sentinel; }});
                        return 0;
                    }}, 0, 1, 1);
                    check(pixel() === "0,0,0,0", "composite with the converted state");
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
fn canvas_paint_resolves_current_color_after_coercion_and_keeps_the_snapshot() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-currentcolor-assignment.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.body.appendChild(document.createElement('canvas'));
  const ctx = canvas.getContext('2d');
  canvas.style.color = 'rgb(1, 2, 3)';
  ctx.fillStyle = 'red';
  ctx.fillStyle = {toString() {
    canvas.style.color = 'rgb(4, 5, 6)';
    return 'currentColor';
  }};
  canvas.style.color = 'rgb(7, 8, 9)';
  ctx.strokeStyle = 'currentcolor';
  ctx.fillRect(0, 0, 1, 1);
  const log = [ctx.fillStyle, ctx.strokeStyle, ctx.getImageData(0, 0, 1, 1).data.join()];
  ctx.strokeStyle = {toString() { canvas.remove(); return 'currentColor'; }};
  const offscreen = new OffscreenCanvas(2, 2).getContext('2d');
  offscreen.fillStyle = 'lime';
  offscreen.fillStyle = 'currentColor';
  return [...log, ctx.strokeStyle, offscreen.fillStyle].join('|');
})()
"#,
        )
        .expect("resolve currentColor when assigning fill and stroke styles");
    assert_eq!(result, "#040506|#070809|4,5,6,255|#000000|#000000");
}

#[test]
fn canvas_fill_rect_uses_native_receivers_transforms_and_alpha_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-fill-rect.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            const realms = [globalThis, document.getElementById('child').contentWindow];
            const checks = [];
            for(let owner=0;owner<2;owner++) for(let callee=0;callee<2;callee++)
                for(const kind of ['element','offscreen'])
                    checks.push(...probe(realms[owner],realms[callee],kind,`window-${{owner}}-${{callee}}-${{kind}}`));
            globalThis.__fillRectChecks = checks;
            return checks.length;
        }})()"#,
        include_str!("canvas_fill_rect.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "328");
    assert_eq!(
        vm.eval("JSON.stringify(__fillRectChecks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn borrowed_canvas_fill_rect_uses_the_original_context_and_transform() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-fill-rect-proxy.test/");
    vm.eval(
        "globalThis.ctx = new OffscreenCanvas(64,64).getContext('2d');\
         ctx.setTransform(1,0,0,1,20,10); ctx.fillStyle='red'; ctx.globalAlpha=.5;",
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const fillRect = OffscreenCanvasRenderingContext2D.prototype.fillRect;
                fillRect.call(ctx,2,2,8,8);
                const hit = Array.from(ctx.getImageData(24,14,1,1).data);
                if(JSON.stringify(hit)!=='[255,0,0,128]') throw Error('native state');
                const main = document.createElement('canvas').getContext('2d');
                const on = CanvasRenderingContext2D.prototype;
                const off = OffscreenCanvasRenderingContext2D.prototype;
                const alpha = Object.getOwnPropertyDescriptor(off, 'globalAlpha');
                off.save.call(ctx);
                alpha.set.call(ctx, .75);
                if (ctx.globalAlpha !== .75 || Reflect.get(off, 'canvas', ctx) !== ctx.canvas) throw Error('shared target');
                off.restore.call(ctx);
                if (alpha.get.call(ctx) !== .5) throw Error('restore');
                on.translate.call(main, 3, 4);
                if (main.getTransform().e !== 3 || main.getTransform().f !== 4) throw Error('main context');
                for (const bad of [ctx, new Proxy(main, {}), new Path2D(), Object.create(on)]) {
                    let converted = false;
                    try {
                        on.translate.call(bad, {valueOf(){ converted = true; return 1; }}, 2);
                        throw Error('expected TypeError');
                    } catch (error) {
                        if (!(error instanceof TypeError) || converted) throw error;
                    }
                }
                let conversions=0, caught;
                try {fillRect.call(new Proxy(ctx,{}),{valueOf(){conversions++;return 2;}},2,8,8);}
                catch(error){caught=error;}
                if(!(caught instanceof TypeError) || conversions!==0) throw Error('author proxy branding');
                return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}
