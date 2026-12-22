use super::*;

#[test]
fn canvas_draw_focus_if_needed_requires_a_focused_descendant() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-focus.test/",
        "<!doctype html><canvas width=40 height=40><label><button>inside</button></label></canvas><input>",
    );
    vm.eval(
        r#"
const canvas = document.querySelector('canvas'), ctx = canvas.getContext('2d');
const inside = canvas.querySelector('button'), outside = document.querySelector('input');
const draw = CanvasRenderingContext2D.prototype.drawFocusIfNeeded;
if (draw.length !== 1 || 'drawFocusIfNeeded' in OffscreenCanvasRenderingContext2D.prototype)
  throw Error('CanvasUserInterface exposure');
ctx.rect(5, 5, 20, 20);
const painted = () => ctx.getImageData(0, 0, 40, 40).data.some(Boolean);
outside.focus();
ctx.drawFocusIfNeeded(inside);
ctx.drawFocusIfNeeded(outside);
if (painted()) throw Error('unexpected focus ring');
inside.focus();
ctx.drawFocusIfNeeded(inside);
if (!painted()) throw Error('missing focus ring');
ctx.clearRect(0, 0, 40, 40);
outside.focus();
ctx.drawFocusIfNeeded(inside);
if (painted()) throw Error('stale focus');
for (const invoke of [
  () => draw.call({}, inside), () => ctx.drawFocusIfNeeded(),
  () => ctx.drawFocusIfNeeded({}), () => ctx.drawFocusIfNeeded(inside, inside),
  () => ctx.drawFocusIfNeeded(new Path2D(), document)
]) {
  try { invoke(); throw Error('accepted an invalid call'); }
  catch (e) { if (!(e instanceof TypeError)) throw e; }
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_draw_focus_if_needed_uses_the_path_and_clip_without_author_styles() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-focus.test/",
        "<!doctype html><canvas width=48 height=40><p tabindex=1>focus</p></canvas>",
    );
    vm.eval(
        r#"
const ctx = document.querySelector('canvas').getContext('2d');
const element = document.querySelector('p');
element.focus();
const pixel = (x, y) => ctx.getImageData(x, y, 1, 1).data[3] > 0;
const path = new Path2D();
path.rect(5, 5, 20, 20);
ctx.beginLayer();
ctx.save();
ctx.rect(0, 0, 24, 40);
ctx.clip();
ctx.beginPath();
ctx.rect(5, 5, 20, 20);
ctx.translate(12, 0);
ctx.globalAlpha = 0;
ctx.globalCompositeOperation = 'destination-out';
ctx.lineWidth = 30;
ctx.filter = 'opacity(0)';
ctx.drawFocusIfNeeded(path, element);
if (ctx.globalAlpha !== 0 || ctx.lineWidth !== 30 || ctx.getTransform().e !== 12)
  throw Error('drawing a ring changed context state');
ctx.restore();
ctx.endLayer();
if (!pixel(17, 15) || pixel(5, 15) || pixel(37, 15) || pixel(28, 5))
  throw Error('explicit path transform or clip');
ctx.clearRect(0, 0, 48, 40);
ctx.translate(12, 0);
ctx.drawFocusIfNeeded(element);
if (!pixel(5, 15) || pixel(17, 15)) throw Error('transformed the default path twice');
ctx.reset();
ctx.moveTo(5, 5);
ctx.lineTo(25, 5);
ctx.lineTo(25, 25);
ctx.drawFocusIfNeeded(element);
if (!pixel(15, 5) || pixel(15, 15)) throw Error('implicitly closed an open path');
"#,
    )
    .unwrap();
}

#[test]
fn canvas_clipping_registered_native_proxies_share_identity_and_reject_author_wrappers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-clip-proxy.test/");
    vm.eval("globalThis.clipContext=new OffscreenCanvas(8,8).getContext('2d');globalThis.clipPath=new Path2D();clipPath.rect(0,0,4,8);clipContext.fillStyle='red';clipContext.fillRect(0,0,8,8);").unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (source, destination) in [
            ("clipContext", "clipContextProxy"),
            ("clipPath", "clipPathProxy"),
        ] {
            let key = crate::util::v8str(scope, source);
            let target =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy)?;
            let key = crate::util::v8str(scope, destination);
            global
                .create_data_property(scope, key.into(), proxy.into())
                .unwrap();
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const clip=OffscreenCanvasRenderingContext2D.prototype.clip;
        clip.call(clipContextProxy,clipPathProxy);
        clipContext.fillStyle='lime';clipContext.fillRect(0,0,8,8);
        const pixel=(x)=>Array.from(clipContext.getImageData(x,1,1,1).data).join();
        if(pixel(1)!=='0,255,0,255'||pixel(6)!=='255,0,0,255')return false;
        OffscreenCanvasRenderingContext2D.prototype.clearRect.call(clipContextProxy,0,0,8,8);
        if(pixel(1)!=='0,0,0,0'||pixel(6)!=='255,0,0,255')return false;
        let conversions=0,traps=0;
        for(const [receiver,path] of [[new Proxy(clipContextProxy,{get(){traps++;throw Error('trap');}}),clipPathProxy],[clipContextProxy,new Proxy(clipPathProxy,{get(){traps++;throw Error('trap');}})]]) {
            let rejected=false;try{clip.call(receiver,path,{toString(){conversions++;return 'nonzero';}});}catch(error){rejected=error instanceof TypeError;}
            if(!rejected)return false;
        }
        return conversions===0&&traps===0;
    })()"#).unwrap(),"true");
}

#[test]
fn canvas_clipping_snapshots_state_and_applies_to_all_drawing_consumers_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-clipping.test/");
    vm.eval("document.body.innerHTML='<iframe id=other></iframe>'")
        .unwrap();
    vm.eval(&format!("const clipProbe={};const clipRealms=[globalThis,document.getElementById('other').contentWindow];\
        globalThis.clipChecks=[];\
        for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)for(const kind of ['element','offscreen'])\
        clipChecks.push(...clipProbe(clipRealms[owner],clipRealms[callee],kind,owner+'-'+callee+'-'+kind));",include_str!("canvas_clipping.js"))).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(clipChecks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("clipChecks.length").unwrap(), "392");
}

#[test]
fn canvas_path_numeric_range_preserves_finite_geometry_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-path-range.test/");
    vm.eval("document.body.innerHTML='<iframe id=other></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "const pathRangeProbe={};const pathRangeRealms=[globalThis,document.getElementById('other').contentWindow];\
         globalThis.pathRangeChecks=[];\
         for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)for(const kind of ['element','offscreen'])\
         pathRangeChecks.push(...pathRangeProbe(pathRangeRealms[owner],pathRangeRealms[callee],kind,owner+'-'+callee+'-'+kind));",
        include_str!("canvas_path_numeric_range.js"),
    )).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(pathRangeChecks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("pathRangeChecks.length").unwrap(), "1624");
}

#[test]
fn canvas_stroke_hit_testing_preserves_styles_transforms_and_webidl_order_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-stroke-hit.test/");
    vm.eval("document.body.innerHTML='<iframe id=other></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "const strokeHitProbe={};const strokeHitRealms=[globalThis,document.getElementById('other').contentWindow];\
         globalThis.strokeHitChecks=[];\
         for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)for(const kind of ['element','offscreen'])\
         strokeHitChecks.push(...strokeHitProbe(strokeHitRealms[owner],strokeHitRealms[callee],kind,owner+'-'+callee+'-'+kind));",
        include_str!("canvas_stroke_hit_testing.js"),
    )).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(strokeHitChecks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("strokeHitChecks.length").unwrap(), "744");
}

#[test]
fn canvas_stroke_hit_testing_accepts_registered_native_context_and_path_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-stroke-hit-proxy.test/");
    vm.eval("globalThis.strokeContext=new OffscreenCanvas(1,1).getContext('2d');globalThis.strokePath=new Path2D();strokePath.moveTo(10,20);strokePath.lineTo(30,20);").unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (source, destination) in [
            ("strokeContext", "strokeContextProxy"),
            ("strokePath", "strokePathProxy"),
        ] {
            let key = crate::util::v8str(scope, source);
            let target =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy)?;
            let key = crate::util::v8str(scope, destination);
            assert_eq!(
                global.create_data_property(scope, key.into(), proxy.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const hit=OffscreenCanvasRenderingContext2D.prototype.isPointInStroke;
        if(!hit.call(strokeContextProxy,strokePathProxy,20,20))return false;
        let conversions=0,traps=0;
        const coordinate={valueOf(){conversions++;return 20;}};
        for(const [receiver,path] of [
            [new Proxy(strokeContextProxy,{get(){traps++;throw Error('trap');}}),strokePathProxy],
            [strokeContextProxy,new Proxy(strokePathProxy,{get(){traps++;throw Error('trap');}})]]) {
            let rejected=false;try{hit.call(receiver,path,coordinate,20);}catch(error){rejected=error instanceof TypeError;}
            if(!rejected)return false;
        }
        return conversions===0&&traps===0;
    })()"#).unwrap(),"true");
}

#[test]
fn canvas_fill_hit_testing_preserves_geometry_and_webidl_order_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-hit-testing.test/");
    vm.eval("document.body.innerHTML='<iframe id=other></iframe>'")
        .unwrap();
    vm.eval(&format!(
        "const canvasHitProbe={};const canvasHitRealms=[globalThis,document.getElementById('other').contentWindow];\
         globalThis.canvasHitChecks=[];\
         for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)for(const kind of ['element','offscreen'])\
         canvasHitChecks.push(...canvasHitProbe(canvasHitRealms[owner],canvasHitRealms[callee],kind,owner+'-'+callee+'-'+kind));",
        include_str!("canvas_hit_testing.js"),
    )).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(canvasHitChecks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("canvasHitChecks.length").unwrap(), "568");
}

#[test]
fn canvas_fill_hit_testing_accepts_registered_native_context_and_path_proxies() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-hit-proxy.test/");
    vm.eval("globalThis.hitContext=new OffscreenCanvas(1,1).getContext('2d');globalThis.hitPath=new Path2D();hitPath.rect(10,10,20,20);").unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (source, destination) in [
            ("hitContext", "hitContextProxy"),
            ("hitPath", "hitPathProxy"),
        ] {
            let key = crate::util::v8str(scope, source);
            let target =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy)?;
            let key = crate::util::v8str(scope, destination);
            assert_eq!(
                global.create_data_property(scope, key.into(), proxy.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const hit=OffscreenCanvasRenderingContext2D.prototype.isPointInPath;
        if(!hit.call(hitContextProxy,hitPathProxy,15,15))return false;
        let conversions=0,traps=0;
        const coordinate={valueOf(){conversions++;return 15;}};
        for(const [receiver,path] of [
            [new Proxy(hitContextProxy,{get(){traps++;throw Error('trap');}}),hitPathProxy],
            [hitContextProxy,new Proxy(hitPathProxy,{get(){traps++;throw Error('trap');}})]]) {
            let rejected=false;
            try{hit.call(receiver,path,coordinate,15,'nonzero');}catch(error){rejected=error instanceof TypeError;}
            if(!rejected)return false;
        }
        return conversions===0&&traps===0;
    })()"#).unwrap(), "true");
}

pub(super) fn canvas_pixels(script: &str, points: &[(u32, u32)], expected: &[u8]) {
    for kind in ["html", "offscreen"] {
        let mut vm = new_storage_test_vm("https://canvas-paths.test/");
        let result = vm
            .eval(&format!(
                r#"(() => {{
                  const canvas = {constructor};
                  canvas.width = canvas.height = 96;
                  const ctx = canvas.getContext('2d');
                  ctx.fillStyle = ctx.strokeStyle = 'red';
                  ctx.lineWidth = 2;
                  {script}
                  return JSON.stringify({points}.map(([x,y]) => ctx.getImageData(x,y,1,1).data[3]));
                }})()"#,
                constructor = if kind == "html" {
                    "document.createElement('canvas')"
                } else {
                    "new OffscreenCanvas(96,96)"
                },
                points = serde_json::to_string(points).unwrap(),
            ))
            .expect("canvas script should execute");
        assert_eq!(
            result,
            serde_json::to_string(expected).unwrap(),
            "{kind}: {script}"
        );
    }
}

#[test]
fn canvas_round_rect_preserves_corner_order_winding_and_radius_validation() {
    let mut vm = new_storage_html_test_vm("https://canvas-rounded-paths.test/");
    let result = vm.eval(r##"
        (() => {
            const contexts = [document.createElement('canvas'), new OffscreenCanvas(100, 100)];
            for (const canvas of contexts) {
              const ctx = canvas.getContext('2d');
              if (typeof ctx.roundRect !== 'function' || ctx.roundRect.length !== 4) return 'method';
              const p = new Path2D();
              p.roundRect(60, 10, -50, 40, [{x:20, y:15}, 0, 0, 0]);
              ctx.fill(p);
              const alpha = (x,y) => ctx.getImageData(x,y,1,1).data[3];
              if (alpha(58,11) || !alpha(11,11) || !alpha(35,25)) return 'reflection';
              ctx.clearRect(0,0,80,80);
              ctx.roundRect(10,10,40,40,100);
              ctx.fill();
              if (alpha(11,11) || !alpha(30,30)) return 'scale';
              ctx.beginPath();
              ctx.rect(10,10,40,40);
              ctx.roundRect(50,10,-40,40,8);
              ctx.clearRect(0,0,80,80);
              ctx.fill();
              if (alpha(30,30)) return 'winding';
              for (const bad of [[], -1, {x: 2, y: -3}, [1,2,3,4,5]]) {
                try { p.roundRect(1,2,3,4,bad); return 'accepted'; }
                catch (e) { if (!(e instanceof RangeError)) return e.name; }
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_arc_quadrants_match_screen_coordinate_direction() {
    // Pixel probes exclude the antialiased boundary; Chromium 145 gives these
    // same results. Checking only the center misses malformed circular paths.
    let points = [(40, 40), (24, 40), (24, 24), (40, 24)];
    canvas_pixels(
        "ctx.moveTo(32,32);ctx.arc(32,32,20,0,Math.PI/2);ctx.closePath();ctx.fill();",
        &points,
        &[255, 0, 0, 0],
    );
    canvas_pixels(
        "ctx.moveTo(32,32);ctx.arc(32,32,20,0,-Math.PI/2,true);ctx.closePath();ctx.fill();",
        &points,
        &[0, 0, 0, 255],
    );
    canvas_pixels(
        "ctx.moveTo(32,32);ctx.arc(32,32,20,0,Math.PI/2,true);ctx.closePath();ctx.fill();",
        &points,
        &[0, 255, 255, 255],
    );
}

#[test]
fn canvas_full_circle_matches_a_disk_away_from_its_boundary() {
    let mut points = Vec::new();
    let mut expected = Vec::new();
    for y in (5..60).step_by(2) {
        for x in (5..60).step_by(2) {
            let distance = (f64::from(x) + 0.5 - 32.0).hypot(f64::from(y) + 0.5 - 32.0);
            if (distance - 20.0).abs() > 2.0 {
                points.push((x, y));
                expected.push(if distance < 20.0 { 255 } else { 0 });
            }
        }
    }
    for arc in [
        "0,2*Math.PI",
        "0,-2*Math.PI,true",
        "0,4*Math.PI",
        "1,1+2*Math.PI",
    ] {
        canvas_pixels(
            &format!("ctx.arc(32,32,20,{arc});ctx.fill();"),
            &points,
            &expected,
        );
    }
}

#[test]
fn canvas_ellipse_preserves_center_and_rotation() {
    canvas_pixels(
        "ctx.ellipse(32,32,20,10,0,0,2*Math.PI);ctx.fill();",
        &[(48, 32), (32, 39), (32, 45), (32, 32)],
        &[255, 255, 0, 255],
    );
    canvas_pixels(
        "ctx.ellipse(32,32,20,10,Math.PI/2,0,2*Math.PI);ctx.fill();",
        &[(32, 48), (39, 32), (45, 32), (32, 32)],
        &[255, 255, 0, 255],
    );
}

#[test]
fn canvas_arc_to_connects_to_the_first_tangent() {
    canvas_pixels(
        "ctx.moveTo(0,20);ctx.arcTo(40,20,40,60,15);ctx.stroke();",
        &[(10, 20), (25, 20), (39, 34), (48, 20), (39, 50)],
        &[255, 255, 255, 0, 0],
    );
}

#[test]
fn canvas_arc_to_does_not_clamp_radius_to_segment_lengths() {
    canvas_pixels(
        "ctx.moveTo(10,20);ctx.arcTo(40,20,40,30,25);ctx.stroke();",
        &[(14, 20), (39, 44), (39, 30), (39, 25)],
        &[255, 255, 0, 0],
    );
}

#[test]
fn hit_testing_implicitly_closes_subpaths_without_moving_the_current_point() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-open-subpath-hit.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  ctx.moveTo(0, 0);
  ctx.lineTo(10, 0);
  ctx.lineTo(10, 10);
  const query = () => [[3, 3], [2, 8], [8, 2]].map(([x, y]) => ctx.isPointInPath(x, y)).join();
  const before = query();
  ctx.lineTo(0, 10);
  return before + '|' + query();
})()
"#,
        )
        .expect("keep implicit closure local to fill hit tests");
    assert_eq!(result, "true,false,true|true,true,true");
}

#[test]
fn canvas_empty_path_commands_establish_the_required_start_point() {
    for command in [
        "ctx.lineTo(10,10);",
        "ctx.quadraticCurveTo(10,10,10,10);",
        "ctx.bezierCurveTo(10,10,10,10,10,10);",
        "ctx.arcTo(10,10,20,20,5);",
    ] {
        canvas_pixels(
            &format!("{command}ctx.lineTo(30,10);ctx.lineTo(30,30);ctx.closePath();ctx.fill();"),
            &[(25, 15), (15, 25)],
            &[255, 0],
        );
    }
}

#[test]
fn canvas_zero_radius_arc_keeps_its_connecting_line() {
    canvas_pixels(
        "ctx.moveTo(5,20);ctx.arc(30,20,0,0,1);ctx.stroke();",
        &[(15, 20), (35, 20)],
        &[255, 0],
    );
}

#[test]
fn canvas_arc_to_degenerate_segments_remain_lines() {
    for arguments in ["30,20,50,20,8", "30,20,30,20,8", "30,20,30,40,0"] {
        canvas_pixels(
            &format!("ctx.moveTo(5,20);ctx.arcTo({arguments});ctx.stroke();"),
            &[(15, 20), (35, 20)],
            &[255, 0],
        );
    }
}

#[test]
fn canvas_resize_discards_the_current_path_even_when_size_is_unchanged() {
    for assignment in [
        "canvas.width=canvas.width",
        "canvas.height=canvas.height",
        "canvas.width=64",
        "canvas.height=0;canvas.height=96",
    ] {
        canvas_pixels(
            &format!("ctx.rect(0,0,10,10);{assignment};ctx.fill();"),
            &[(5, 5)],
            &[0],
        );
    }
}

#[test]
fn canvas_pixel_bounds_follow_the_same_dimension_prefixes_as_the_idl() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const canvas = document.createElement('canvas');
        canvas.setAttribute('width', ' +3px');
        canvas.setAttribute('height', '2rows');
        if (canvas.width !== 3 || canvas.height !== 2) return 'dimensions';
        const ctx = canvas.getContext('2d');
        ctx.fillRect(0, 0, 4, 3);
        if (ctx.getImageData(2, 1, 1, 1).data[3] !== 255 ||
            ctx.getImageData(3, 1, 1, 1).data[3] !== 0) return 'pixels';
        canvas.setAttribute('width', '-0px');
        canvas.setAttribute('height', '-1');
        return canvas.width === 0 && canvas.height === 150 ? 'ok' : 'defaults';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_dimension_attribute_mutation_resets_path_and_transform() {
    let mut vm = new_storage_test_vm("https://canvas-reset.test/");
    let result = vm.eval(r#"(() => {
      const canvas = document.createElement('canvas');
      canvas.width=96;canvas.height=96;
      const ctx=canvas.getContext('2d');
      ctx.translate(30,0);ctx.rect(0,0,10,10);
      canvas.setAttribute('width','96');
      ctx.fill();
      const old=ctx.getImageData(35,5,1,1).data[3];
      ctx.rect(0,0,10,10);ctx.fill();
      return JSON.stringify([old,ctx.getImageData(5,5,1,1).data[3],ctx.getImageData(35,5,1,1).data[3]]);
    })()"#).unwrap();
    assert_eq!(result, "[0,255,0]");
}

#[test]
fn canvas_resize_resets_all_implemented_drawing_state_without_replacing_context() {
    for constructor in [
        "document.createElement('canvas')",
        "new OffscreenCanvas(96,96)",
    ] {
        let mut vm = new_storage_test_vm("https://canvas-state.test/");
        let result=vm.eval(&format!(r#"(() => {{
          const canvas={constructor},ctx=canvas.getContext('2d');
          ctx.fillStyle='red';ctx.strokeStyle='blue';ctx.font='30px serif';
          ctx.lineWidth=8;ctx.miterLimit=4;ctx.lineCap='round';ctx.lineJoin='bevel';
          ctx.lineDashOffset=3;ctx.setLineDash([2,3]);ctx.globalAlpha=.5;
          ctx.globalCompositeOperation='copy';ctx.imageSmoothingEnabled=false;
          ctx.imageSmoothingQuality='high';ctx.translate(20,0);
          canvas.height=canvas.height;
          return JSON.stringify([ctx===canvas.getContext('2d'),ctx.fillStyle,ctx.strokeStyle,ctx.font,
            ctx.lineWidth,ctx.miterLimit,ctx.lineCap,ctx.lineJoin,ctx.lineDashOffset,ctx.getLineDash(),
            ctx.globalAlpha,ctx.globalCompositeOperation,ctx.imageSmoothingEnabled,ctx.imageSmoothingQuality]);
        }})()"#)).unwrap();
        assert_eq!(
            result,
            r##"[true,"#000000","#000000","10px sans-serif",1,10,"butt","miter",0,[],1,"source-over",true,"low"]"##
        );
    }
}

#[test]
fn canvas_path_state_is_independent_between_contexts_and_after_reset() {
    let mut vm = new_storage_test_vm("https://canvas-independent.test/");
    assert_eq!(vm.eval(r#"(() => {
      const a=new OffscreenCanvas(20,20), b=new OffscreenCanvas(20,20);
      const x=a.getContext('2d'),y=b.getContext('2d');
      x.rect(0,0,10,10);y.rect(10,10,10,10);a.width=20;
      x.fill();y.fill();
      return JSON.stringify([x.getImageData(5,5,1,1).data[3],y.getImageData(15,15,1,1).data[3],y.getImageData(5,5,1,1).data[3]]);
    })()"#).unwrap(),"[0,255,0]");
}

#[test]
fn canvas_later_transforms_do_not_move_recorded_geometry() {
    for transform in [
        "ctx.translate(20,0)",
        "ctx.scale(2,3)",
        "ctx.rotate(Math.PI/2)",
    ] {
        canvas_pixels(
            &format!("ctx.rect(5,5,10,10);{transform};ctx.fill();"),
            &[(10, 10), (30, 10), (20, 30)],
            &[255, 0, 0],
        );
    }
}

#[test]
fn canvas_path_records_each_commands_coordinate_system() {
    canvas_pixels(
        "ctx.rect(0,0,10,10);ctx.translate(20,0);ctx.rect(0,0,10,10);ctx.resetTransform();ctx.fill();",
        &[(5, 5), (25, 5), (45, 5)],
        &[255, 255, 0],
    );
    // Adapted from WPT 2d.path.transformation.changing. The final CTM must
    // not be applied a second time to the previously recorded rectangle.
    canvas_pixels(
        "ctx.moveTo(0,0);ctx.translate(40,0);ctx.lineTo(0,0);ctx.translate(0,40);ctx.lineTo(0,0);ctx.translate(-40,0);ctx.lineTo(0,0);ctx.translate(1000,1000);ctx.rotate(Math.PI/2);ctx.scale(.1,.1);ctx.fill();",
        &[(20, 20), (50, 50)],
        &[255, 0],
    );
}

#[test]
fn canvas_current_transform_changes_stroke_metrics_not_path_position() {
    // Same contract as WPT 2d.path.stroke.scale1/scale2.
    canvas_pixels(
        "ctx.moveTo(10,20);ctx.lineTo(30,20);ctx.scale(2,3);ctx.lineWidth=4;ctx.stroke();",
        &[(15, 15), (15, 20), (15, 25), (15, 27), (40, 60)],
        &[255, 255, 255, 0, 0],
    );
    canvas_pixels(
        "ctx.moveTo(10,20);ctx.lineTo(30,20);ctx.rotate(Math.PI/2);ctx.scale(3,2);ctx.lineWidth=4;ctx.stroke();",
        &[(15, 15), (15, 20), (15, 25), (15, 27)],
        &[255, 255, 255, 0],
    );
}

#[test]
fn canvas_stroke_dashes_follow_the_current_transform() {
    canvas_pixels(
        "ctx.moveTo(10,20);ctx.lineTo(90,20);ctx.scale(2,1);ctx.setLineDash([10,10]);ctx.stroke();",
        &[
            (15, 20),
            (25, 20),
            (35, 20),
            (45, 20),
            (55, 20),
            (65, 20),
            (75, 20),
        ],
        &[255, 255, 0, 0, 255, 255, 0],
    );
}

#[test]
fn canvas_arc_to_resolves_the_old_point_in_the_new_user_space() {
    canvas_pixels(
        "ctx.moveTo(10,20);ctx.translate(20,0);ctx.arcTo(20,20,20,50,10);ctx.stroke();",
        &[(15, 20), (30, 20), (39, 29), (50, 20)],
        &[255, 255, 255, 0],
    );
}

#[test]
fn canvas_continuing_a_closed_subpath_does_not_transform_its_start_again() {
    canvas_pixels(
        "ctx.moveTo(5,5);ctx.lineTo(15,5);ctx.lineTo(15,15);ctx.closePath();ctx.translate(20,0);ctx.lineTo(-15,25);ctx.stroke();",
        &[(5, 20), (25, 20)],
        &[255, 0],
    );
}

#[test]
fn round_rect_converts_the_entire_sequence_before_rejecting_its_size() {
    let mut vm = new_parsed_test_vm(
        "https://round-rect-converts-the-entire.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const path = new Path2D();
  path.rect(0, 0, 2, 2);
  const sentinel = {};
  const order = [];
  const last = {
    get x() { order.push('x'); return 1; },
    get z() { order.push('z'); throw sentinel; }
  };
  try {
    path.roundRect(3, 0, 4, 4, [1, 1, 1, 1, last]);
    return 'accepted';
  } catch (error) {
    if (error !== sentinel) return error.name;
  }
  const ctx = document.createElement('canvas').getContext('2d');
  ctx.fill(path);
  const alpha = (x, y) => ctx.getImageData(x, y, 1, 1).data[3];
  return [order.join(), alpha(0, 0), alpha(4, 1)].join('|');
})()
"#,
        )
        .expect("preserve conversion errors in overlong roundRect sequences");
    assert_eq!(result, "x,z|255|0");
}

#[test]
fn canvas_clear_rect_clears_the_entire_scaled_frame() {
    canvas_pixels(
        "ctx.setTransform(2,0,0,2,0,0);ctx.fillRect(0,0,48,48);ctx.globalAlpha=0;ctx.clearRect(0,0,48,48);",
        &[(0, 0), (95, 0), (0, 95), (95, 95)],
        &[0, 0, 0, 0],
    );
}

#[test]
fn canvas_clear_rect_transforms_signed_edges_before_rounding_and_preserves_the_path() {
    canvas_pixels(
        "ctx.fillRect(0,0,96,96);ctx.rect(26,24,5,5);ctx.setTransform(-1.5,0,0,2,40,20);
         ctx.clearRect(11,10,-10,-10);ctx.resetTransform();ctx.fill();",
        &[(23, 20), (24, 20), (28, 26), (38, 39), (39, 39), (38, 40)],
        &[255, 0, 255, 0, 255, 255],
    );
}

#[test]
fn canvas_clear_rect_only_clears_inside_rotated_and_sheared_edges() {
    canvas_pixels(
        "ctx.fillRect(0,0,96,96);ctx.setTransform(1,1,-1,1,48,8);ctx.clearRect(0,0,24,24);",
        &[(48, 32), (26, 32), (26, 10), (70, 54), (4, 4)],
        &[0, 0, 255, 255, 255],
    );
    canvas_pixels(
        "ctx.fillRect(0,0,96,96);ctx.setTransform(1,0,1,1,-12,0);ctx.clearRect(0,0,24,24);",
        &[(0, 2), (0, 22), (32, 22), (32, 2)],
        &[0, 255, 0, 255],
    );
}

#[test]
fn canvas_clear_rect_ignores_empty_nonfinite_and_singular_rectangles() {
    canvas_pixels(
        "ctx.fillRect(0,0,96,96);ctx.clearRect(1.25,0,0,20);ctx.clearRect(0,0,Infinity,20);
         ctx.scale(0,1);ctx.clearRect(0,0,96,96);",
        &[(1, 5), (10, 10)],
        &[255, 255],
    );
}

#[test]
fn canvas_hit_testing_rejects_boundaries_cancelled_by_the_fill_rule() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-cancelled-boundaries.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const rect = new Path2D();
  rect.rect(1, 1, 10, 10);
  const doubled = new Path2D(rect);
  doubled.addPath(rect);
  const reversed = new Path2D(rect);
  reversed.rect(11, 1, -10, 10);
  const query = (p, rule) => [1, 4].map(x => ctx.isPointInPath(p, x, 5, rule)).join();
  return [
    query(doubled, 'nonzero'), query(doubled, 'evenodd'),
    query(reversed, 'nonzero'), query(rect, 'evenodd')
  ].join('|');
})()
"#,
        )
        .expect("distinguish filled edges from coincident paths with no interior");
    assert_eq!(result, "true,true|false,false|false,false|true,true");
}

#[test]
fn fill_hit_testing_uses_the_supplied_path_and_winding_rule() {
    let mut vm = new_parsed_test_vm(
        "https://fill-hit-testing-uses-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  ctx.rect(60, 60, 12, 12);
  const p = new Path2D();
  p.rect(0, 0, 40, 40);
  p.rect(10, 10, 20, 20);
  const hits = [
    ctx.isPointInPath(p, 20, 20),
    ctx.isPointInPath(p, 20, 20, 'evenodd'),
    ctx.isPointInPath(p, 0, 10, 'evenodd'),
    ctx.isPointInPath(p, Infinity, 1),
    ctx.isPointInPath(20, 20),
    ctx.isPointInPath(65, 65)
  ];
  const order = [];
  const x = {valueOf() { order.push('x'); return 105; }};
  const y = {valueOf() { order.push('y'); return 5; }};
  const rule = {toString() {
    order.push('rule');
    ctx.translate(100, 0);
    return 'nonzero';
  }};
  hits.push(ctx.isPointInPath(p, x, y, rule), ctx.isPointInPath(p, 5, 5));
  hits.push(ctx.isPointInPath(65, 65), order.join());
  return hits.join('|');
})()
"#,
        )
        .expect("keep explicit fill hit tests separate from the current path");
    assert_eq!(
        result,
        "true|false|true|false|false|true|true|false|true|x,y,rule"
    );
}

#[test]
fn canvas_stroke_rect_uses_current_transform_without_changing_default_path() {
    canvas_pixels(
        "ctx.rect(5,5,10,10);ctx.translate(20,0);ctx.strokeRect(0,30,10,10);ctx.resetTransform();ctx.fill();",
        &[(10, 10), (25, 35), (20, 35)],
        &[255, 0, 255],
    );
}

#[test]
fn a_singular_hit_transform_leaves_the_source_path_reusable() {
    let mut vm = new_parsed_test_vm(
        "https://path2d-singular-hit-recovery.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = new OffscreenCanvas(16, 16).getContext('2d');
  const path = new Path2D();
  path.rect(0, 0, 10, 10);
  ctx.rect(1, 1, 2, 2);
  ctx.save();
  ctx.setTransform(0, 0, 0, 1, 4, 0);
  const line = ctx.isPointInPath(path, 4, 5);
  ctx.setTransform(0, 0, 0, 0, 4, 5);
  const point = ctx.isPointInPath(path, 4, 5);
  ctx.restore();
  const current = ctx.isPointInPath(2, 2);
  return [line, point, current, ctx.isPointInPath(path, 4, 5)].join('|');
})()
"#,
        )
        .expect("restore explicit hit geometry after singular transforms");
    assert_eq!(result, "false|false|true|true");
}

#[test]
fn canvas_singular_transform_suppresses_paint_without_losing_the_old_path() {
    canvas_pixels(
        "ctx.rect(5,5,10,10);ctx.scale(0,1);ctx.fill();ctx.stroke();",
        &[(10, 10)],
        &[0],
    );
    canvas_pixels(
        "ctx.rect(5,5,10,10);ctx.scale(0,1);ctx.fill();ctx.resetTransform();ctx.fill();",
        &[(10, 10)],
        &[255],
    );
}

#[test]
fn canvas_small_invertible_scale_is_not_treated_as_singular() {
    canvas_pixels(
        "ctx.scale(1e-9,1e-9);ctx.rect(0,0,1e10,1e10);ctx.fill();",
        &[(5, 5), (15, 5)],
        &[255, 0],
    );
}

#[test]
fn canvas_empty_curves_and_reopened_subpaths_map_the_start_exactly_once() {
    for curve in [
        "ctx.quadraticCurveTo(0,0,20,0)",
        "ctx.bezierCurveTo(0,0,10,0,20,0)",
    ] {
        canvas_pixels(
            &format!(
                r#"
                ctx.translate(16, 12);
                {curve};
                ctx.lineTo(0, 20);
                ctx.closePath();
                ctx.translate(32, 32);
                ctx.lineTo(0, -32);
                ctx.resetTransform();
                ctx.stroke();
            "#
            ),
            &[(16, 24), (38, 12), (32, 24), (48, 44)],
            &[255, 255, 0, 0],
        );
    }
}

#[test]
fn canvas_curves_are_transformed_when_recorded() {
    for curve in [
        "ctx.quadraticCurveTo(5,0,10,0)",
        "ctx.bezierCurveTo(3,0,7,0,10,0)",
    ] {
        canvas_pixels(
            &format!(
                "ctx.translate(10,20);ctx.moveTo(0,0);{curve};ctx.resetTransform();ctx.stroke();"
            ),
            &[(15, 20), (15, 0)],
            &[255, 0],
        );
    }
    canvas_pixels(
        "ctx.translate(20,20);ctx.arc(12,12,10,0,2*Math.PI);ctx.resetTransform();ctx.fill();",
        &[(32, 32), (12, 12)],
        &[255, 0],
    );
}

#[test]
fn path2d_add_path_snapshots_the_source_when_appending_to_itself() {
    let mut vm = new_parsed_test_vm(
        "https://path2d-add-path-snapshots-the.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const path = new Path2D();
  path.rect(0, 0, 2, 2);
  path.addPath(path, {e: 4});
  path.addPath(path, {f: 4});
  const ctx = document.createElement('canvas').getContext('2d');
  ctx.fill(path);
  const alpha = (x, y) => ctx.getImageData(x, y, 1, 1).data[3];
  return [0, 2, 4, 8].map(y => [0, 2, 4, 8].map(x => alpha(x, y)).join()).join('|');
})()
"#,
        )
        .expect("cover transformed Path2D self-appends");
    assert_eq!(result, "255,0,255,0|0,0,0,0|255,0,255,0|0,0,0,0");
}

#[test]
fn path2d_add_path_rejects_conflicting_aliases_atomically() {
    let mut vm = new_parsed_test_vm(
        "https://path2d-add-path-rejects-conflicting-aliases.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const ctx = new OffscreenCanvas(12, 4).getContext("2d");
                const src = new Path2D(), dest = new Path2D();
                src.rect(4, 0, 4, 4);
                dest.rect(0, 0, 4, 4);
                const sentinel = {};
                check(caught(() => dest.addPath(src, {a: 1, m11: 2})) instanceof TypeError, "aliases");
                check(caught(() => dest.addPath(src, {get e() { throw sentinel; }})) === sentinel, "getter");
                const alpha = x => ctx.getImageData(x, 2, 1, 1).data[3];
                ctx.fill(dest);
                check(alpha(2) === 255 && alpha(6) === 0, "unchanged after failure");
                dest.addPath(src, {e: 4, m41: 4});
                ctx.fill(dest);
                check(alpha(2) === 255 && alpha(6) === 0 && alpha(10) === 255, "translated append");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn canvas_path2d_stroke_uses_the_paint_transform_and_keeps_the_current_path() {
    canvas_pixels(
        r#"
        const line = new Path2D();
        line.moveTo(8,8);
        line.lineTo(32,8);
        ctx.moveTo(8,12);
        ctx.lineTo(26,12);
        ctx.translate(32,24);
        ctx.scale(1,2);
        ctx.stroke(line);
        ctx.resetTransform();
        ctx.stroke();
        ctx.translate(0,56);
        ctx.stroke(line);
        "#,
        &[
            (52, 39),
            (52, 40),
            (52, 37),
            (20, 12),
            (20, 64),
            (20, 8),
            (20, 40),
            (52, 64),
        ],
        &[255, 255, 0, 255, 255, 0, 0, 0],
    );
}

#[test]
fn canvas_path_rasterization_clips_to_the_bitmap_with_transformed_caps() {
    canvas_pixels(
        r#"
        ctx.lineWidth = 8;
        ctx.lineCap = 'square';
        ctx.translate(1,1);
        ctx.scale(2,1);
        ctx.moveTo(-6,-3);
        ctx.lineTo(3,-3);
        ctx.stroke();
        ctx.resetTransform();
        ctx.fillRect(92,92,10,10);
        "#,
        &[
            (0, 0),
            (12, 0),
            (17, 0),
            (12, 3),
            (95, 95),
            (91, 95),
            (90, 92),
        ],
        &[255, 255, 0, 0, 255, 0, 0],
    );
}

#[test]
fn canvas_stroke_crop_preserves_overlapping_subpaths_and_acute_miters() {
    canvas_pixels(
        r#"
        ctx.fillRect(0,0,96,96);
        ctx.globalCompositeOperation = 'copy';
        ctx.globalAlpha = 0.5;
        ctx.lineWidth = 4;
        ctx.lineCap = 'round';
        ctx.translate(0,20);
        for (const x of [8,8,104]) {
            ctx.moveTo(x,0);
            ctx.quadraticCurveTo(x+10,20,x+20,0);
        }
        ctx.moveTo(44,20);
        ctx.lineTo(50,-10);
        ctx.lineTo(56,20);
        ctx.stroke();
        "#,
        &[(6, 20), (18, 30), (18, 24), (50, 5), (85, 50)],
        &[128, 128, 0, 128, 0],
    );
}

#[test]
fn canvas_path_drawing_uses_native_bitmap_dimensions() {
    let mut vm = new_storage_test_vm("https://canvas-paths.test/");
    let actual = vm
        .eval(
            r#"(() => {
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 40;
        const ctx = canvas.getContext('2d');
        const path = new Path2D();
        let reads = 0;
        Object.defineProperty(canvas, 'width', {
            get() {
                reads++;
                path.rect(24, 4, 8, 8);
                return 40;
            }
        });
        path.rect(4, 4, 8, 8);
        ctx.fill(path);
        const alpha = x => ctx.getImageData(x, 6, 1, 1).data[3];
        return JSON.stringify([reads, alpha(8), alpha(28)]);
    })()"#,
        )
        .expect("drawing must use native HTMLCanvasElement dimensions");
    assert_eq!(actual, "[0,255,0]");
}

#[test]
fn canvas_path_rasterization_keeps_far_edges_after_wide_bounds() {
    canvas_pixels(
        r#"
        ctx.moveTo(-100000000, 4);
        ctx.rect(0, 4, 20, 16);
        ctx.fill();

        ctx.beginPath();
        ctx.lineWidth = 2;
        ctx.miterLimit = 1;
        ctx.moveTo(-100000000, 36);
        ctx.moveTo(0, 36);
        ctx.lineTo(20, 36);
        ctx.stroke();
        "#,
        &[(18, 8), (19, 8), (20, 8), (19, 36), (20, 36)],
        &[255, 255, 0, 255, 0],
    );
}

#[test]
fn canvas_path2d_copies_svg_paths_and_appends_with_a_matrix() {
    canvas_pixels(
        r#"
        const source = new Path2D('M 8 8 h 24 v 24 H 8 z M 14 14 h 10 v 10 H 14 z X');
        const copy = new Path2D(source);
        source.rect(78,8,8,8);
        copy.addPath(copy, new DOMMatrix([1,0,0,1,32,0]));
        copy.addPath(source, {e: Infinity});
        ctx.translate(4,0);
        ctx.fill(copy, 'evenodd');
        ctx.setTransform(1,0,0,1,0,40);
        ctx.fill(copy);
        "#,
        &[
            (14, 10),
            (46, 10),
            (20, 19),
            (53, 19),
            (84, 10),
            (18, 59),
            (50, 59),
        ],
        &[255, 255, 0, 0, 0, 255, 255],
    );
}

#[test]
fn line_dash_snapshots_are_private_across_save_and_restore() {
    let mut vm = new_parsed_test_vm(
        "https://line-dash-snapshots-are-private.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const source = [2, 3, 4];
  ctx.setLineDash(source);
  ctx.lineDashOffset = 5;
  ctx.save();
  source[0] = 50;
  ctx.getLineDash().fill(0);
  ctx.setLineDash([8, 1]);
  ctx.lineDashOffset = -1;
  ctx.restore();
  const snapshot = ctx.getLineDash();
  const saved = snapshot.join(',');
  snapshot.reverse();
  ctx.restore();
  return [saved, ctx.getLineDash().join(','), ctx.lineDashOffset].join('|');
})()
"#,
        )
        .expect("isolate dash arrays across saved drawing states");
    assert_eq!(result, "2,3,4,2,3,4|2,3,4,2,3,4|5");
}

#[test]
fn canvas_path2d_uses_native_brands_across_realms_and_converts_arguments() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-path2d.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let result = vm
        .eval(
            r#"(() => {
                const child = document.getElementById('child').contentWindow;
                class CustomPath extends child.Path2D {}
                const source = new CustomPath();
                Path2D.prototype.rect.call(source, 2, 2, 6, 6);
                const path = new Path2D(source);
                const ctx = document.createElement('canvas').getContext('2d');
                ctx.fill(path);
                const throws = (name, action) => {
                    try { action(); } catch (error) { return error.name === name; }
                    return false;
                };
                const spoof = Object.create(Path2D.prototype);
                return [
                    Path2D.length === 0 && Path2D.prototype.addPath.length === 1,
                    path instanceof Path2D && source instanceof CustomPath,
                    ctx.getImageData(4,4,1,1).data[3] === 255,
                    throws('TypeError', () => Path2D()),
                    throws('TypeError', () => Path2D.prototype.rect.call(spoof, 0,0,1,1)),
                    throws('TypeError', () => ctx.rect.call(path, 0,0,1,1)),
                    throws('TypeError', () => path.moveTo(1)),
                    throws('IndexSizeError', () => path.arc(1,1,-1,0,1)),
                    throws('TypeError', () => path.addPath(spoof)),
                    throws('TypeError', () => path.addPath(source, { e: 2, m41: 3 })),
                    throws('TypeError', () => ctx.stroke(spoof)),
                    throws('TypeError', () => ctx.fill(path, 'invalid'))
                ].every(Boolean);
            })()"#,
        )
        .expect("Path2D bindings should execute across realms");
    assert_eq!(result, "true");
}

#[test]
fn reset_clears_the_bitmap_path_clip_and_saved_drawing_state() {
    canvas_pixels(
        r#"
          ctx.fillRect(0,0,96,96);
          ctx.translate(10,10);
          ctx.rect(0,0,20,20);
          ctx.clip();
          ctx.save();
          ctx.reset();
          ctx.restore();
          if (ctx.lineWidth !== 1) throw Error('saved state survived reset');
          ctx.fill();
          ctx.fillRect(1,1,3,3);
        "#,
        &[(2, 2), (12, 12), (40, 40)],
        &[255, 0, 0],
    );
}

#[test]
fn canvas_clear_composite_operation_round_trips_as_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://clear-composite-state.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const canvases = [document.createElement('canvas'), new OffscreenCanvas(2, 2)];
            const contexts = canvases.map(canvas => canvas.getContext('2d'));
            for (const [i, ctx] of contexts.entries()) {
                ctx.globalCompositeOperation = 'xor';
                let conversions = 0;
                ctx.globalCompositeOperation = { toString() { conversions++; return 'clear'; } };
                if (conversions !== 1 || ctx.globalCompositeOperation !== 'clear') return 'clear';
                for (const invalid of ['Clear', ' clear', 'clear ', 'unknown']) {
                    ctx.globalCompositeOperation = invalid;
                    if (ctx.globalCompositeOperation !== 'clear') return invalid;
                }
                if (contexts[1 - i].globalCompositeOperation !== 'source-over') return 'shared';
                ctx.globalCompositeOperation = 'copy';
                if (ctx.globalCompositeOperation !== 'copy') return 'replacement';
                ctx.globalCompositeOperation = 'clear';
                canvases[i].width++;
                if (ctx.globalCompositeOperation !== 'source-over') return 'resize';
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_paths_composite_inside_and_outside_the_raster_bounds() {
    let mut vm = new_storage_html_test_vm("https://canvas-path-operators.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const c = document.createElement('canvas');
            c.width = 8; c.height = 3;
            const ctx = c.getContext('2d');
            const at = (x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data).join();
            ctx.fillStyle = 'blue';
            ctx.fillRect(0, 0, 8, 3);
            ctx.globalCompositeOperation = 'copy';
            ctx.fillStyle = 'red';
            ctx.fillRect(2, 0, 4, 3);
            const inside = at(4,1), outside = at(0,1);
            ctx.globalCompositeOperation = 'destination-out';
            ctx.lineWidth = 2;
            ctx.beginPath();
            ctx.moveTo(3,0);
            ctx.lineTo(3,3);
            ctx.stroke();
            const erased = at(3,1), retained = at(4,1);
            ctx.globalCompositeOperation = 'multiply';
            ctx.fillStyle = 'lime';
            ctx.beginPath();
            ctx.rect(4,0,1,3);
            ctx.fill();
            const blend = at(4,1);
            ctx.globalCompositeOperation = 'source-in';
            ctx.fillRect(20, 1, 2, 1);
            const offscreen = at(5,1);
            const clear = '0,0,0,0';
            if (inside !== '255,0,0,255' || outside !== clear) return 'copy ' + [inside, outside];
            if (erased !== clear || retained !== inside) return 'stroke ' + [erased, retained];
            if (blend !== '0,0,0,255') return 'multiply ' + blend;
            if (offscreen !== clear) return 'source-in ' + offscreen;
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_stroke_rect_respects_destination_out_on_both_surface_types() {
    canvas_pixels(
        "ctx.fillRect(0,0,96,96);ctx.globalCompositeOperation='destination-out';ctx.strokeRect(10,10,40,40);",
        &[(10, 30), (25, 25), (80, 80)],
        &[0, 255, 255],
    );
}

#[test]
fn canvas_nested_save_restores_drawing_state_without_restoring_the_path_or_bitmap() {
    canvas_pixels(
        r#"
          ctx.restore();
          ctx.save();
          ctx.translate(0,27);
          ctx.rect(0,0,10,10);
          ctx.save();
          ctx.translate(0,20);
          ctx.fillRect(0,0,10,10);
          ctx.restore();
          ctx.fillRect(15,0,10,10);
          ctx.restore();
          ctx.fill();
          ctx.fillRect(30,0,10,10);
        "#,
        &[(5, 5), (5, 32), (5, 52), (20, 32), (35, 5), (35, 32)],
        &[0, 255, 255, 255, 255, 0],
    );
}

#[test]
fn canvas_paint_state_preserves_precision_and_handles_reentrant_setters() {
    let mut vm = new_storage_html_test_vm("https://canvas-state.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(256,256)]) {
                const ctx = canvas.getContext('2d');
                const read = () => JSON.stringify([ctx.lineWidth, ctx.lineCap, ctx.lineJoin,
                    ctx.miterLimit, ctx.lineDashOffset, ctx.getLineDash(),
                    ctx.globalAlpha, ctx.globalCompositeOperation]);
                const defaults = [1,'butt','miter',10,0,[],1,'source-over'];
                if (read() !== JSON.stringify(defaults)) return 'defaults';
                const x = 1 + 2 ** -40;
                ctx.lineWidth = x;
                ctx.lineCap = 'square';
                ctx.lineJoin = 'bevel';
                ctx.miterLimit = x;
                ctx.lineDashOffset = -x;
                ctx.setLineDash([x]);
                ctx.globalAlpha = x / 2;
                ctx.globalCompositeOperation = 'destination-over';
                const expected = [x,'square','bevel',x,-x,[x,x],x/2,'destination-over'];
                ctx.save();
                ctx.setLineDash([4,2]);
                ctx.lineCap = 'round';
                ctx.lineJoin = 'miter';
                ctx.miterLimit = 3;
                ctx.lineDashOffset = 0;
                ctx.globalAlpha = 0;
                ctx.globalCompositeOperation = 'copy';
                ctx.lineWidth = {valueOf() { ctx.restore(); return 3.5; }};
                expected[0] = 3.5;
                ctx.lineWidth = -1;
                ctx.miterLimit = 0;
                ctx.globalAlpha = Infinity;
                ctx.globalCompositeOperation = 'COPY';
                ctx.lineDashOffset = NaN;
                ctx.lineJoin = 'Round';
                ctx.getLineDash()[0] = 10;
                if (read() !== JSON.stringify(expected)) return read();
                ctx.lineCap = {toString() { ctx.lineJoin = 'round'; return 'butt'; }};
                if (ctx.lineCap !== 'butt' || ctx.lineJoin !== 'round') return 'conversion';
                ctx.save();
                canvas.width = canvas.width;
                ctx.restore();
                if (read() !== JSON.stringify(defaults)) return 'resize';
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_saved_styles_keep_pattern_identity_and_clear_on_resize() {
    let mut vm = new_storage_test_vm("https://canvas-state.test/");
    let result = vm
        .eval(
            r#"(() => {
        const canvas = document.createElement('canvas'), ctx = canvas.getContext('2d');
        const pattern = ctx.createPattern(document.createElement('canvas'), 'repeat');
        ctx.fillStyle = pattern;
        ctx.strokeStyle = 'red';
        ctx.textBaseline = 'hanging';
        ctx.font = '16px serif';
        ctx.setLineDash([2,4]);
        ctx.globalAlpha = .5;
        ctx.save();
        ctx.fillStyle = 'blue';
        ctx.strokeStyle = pattern;
        ctx.textBaseline = 'top';
        ctx.font = '10px sans-serif';
        ctx.setLineDash([]);
        ctx.globalAlpha = 1;
        ctx.restore();
        const restored = [ctx.fillStyle === pattern, ctx.strokeStyle, ctx.textBaseline,
                          ctx.font, ctx.getLineDash(), ctx.globalAlpha];
        ctx.save();
        canvas.width = canvas.width;
        ctx.restore();
        return JSON.stringify([...restored, ctx.fillStyle, ctx.globalAlpha]);
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r##"[true,"#ff0000","hanging","16px serif",[2,4],0.5,"#000000",1]"##
    );
}
