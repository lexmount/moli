use super::*;

async fn drain_canvas_image_load_event_tasks(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) -> usize {
    let mut count = 0;
    while page
        .run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            loader,
        )
        .await
        .expect("canvas/image DOM-manipulation task should run")
    {
        count += 1;
    }
    count
}

async fn run_one_canvas_image_load_event_task(
    page: &mut crate::runtime::PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    assert_eq!(
        drain_canvas_image_load_event_tasks(page, loader).await,
        1,
        "the fixture should enqueue exactly one DOM-manipulation task"
    );
}

#[test]
fn negative_dirty_extents_write_pixels_independently_of_the_drawing_state() {
    let mut vm = new_parsed_test_vm(
        "https://negative-dirty-extents-write-pixels.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const source = ctx.createImageData(3, 1);
  source.data.set([1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255]);
  ctx.translate(20, 20);
  ctx.globalAlpha = 0;
  ctx.beginPath();
  ctx.rect(0, 0, 0, 0);
  ctx.clip();
  ctx.putImageData(source, 1, 0, 3, 1, -2, -1);
  return ctx.getImageData(1, 0, 3, 1).data.join(',');
})()
"#,
        )
        .expect("check signed dirty rectangles under an empty clip");
    assert_eq!(result, "0,0,0,0,5,6,7,255,9,10,11,255");
}

#[test]
fn canvas_font_stretch_and_variant_caps_round_trip_with_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-font-enums.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const ctx = canvas.getContext('2d');
              for (const [key, values] of [
                ['fontStretch', ['ultra-condensed','extra-condensed','condensed','semi-condensed','semi-expanded','expanded','extra-expanded','ultra-expanded']],
                ['fontVariantCaps', ['small-caps','all-small-caps','petite-caps','all-petite-caps','unicase','titling-caps']]
              ]) {
                if (ctx[key] !== 'normal') return key;
                ctx.save();
                for (const value of values) {
                  ctx[key] = {toString() { return value; }};
                  ctx[key] = value.toUpperCase();
                  if (ctx[key] !== value) return 'enum:' + value;
                }
                ctx.save();
                ctx[key] = 'normal';
                ctx.restore();
                if (ctx[key] !== values.at(-1)) return 'restore';
                ctx.restore();
                if (ctx[key] !== 'normal') return 'default';
                ctx[key] = values[0];
                canvas.width = 3;
                if (ctx[key] !== 'normal') return 'reset';
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_text_style_enum_setters_validate_and_restore_drawing_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-fontenum.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const settings = [
    ['fontKerning', 'auto', 'none'],
    ['fontStretch', 'normal', 'ultra-expanded'],
    ['fontVariantCaps', 'normal', 'all-petite-caps'],
    ['textRendering', 'auto', 'optimizeLegibility'],
  ];
  for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 24)]) {
    const ctx = canvas.getContext('2d');
    ctx.save();
    for (const [key, initial, token] of settings) {
      const {get, set} = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), key);
      if (get.call(ctx) !== initial) throw Error(key + ' initial');
      let conversions = 0;
      const value = {toString() { ++conversions; return token; }};
      try { set.call({}, value); throw Error('bad receiver ' + key); }
      catch (e) { if (!(e instanceof TypeError) || conversions) throw e; }
      set.call(ctx, value);
      if (conversions !== 1 || get.call(ctx) !== token) throw Error(key);
      for (const invalid of [token.toUpperCase(), ' ' + token, null, undefined]) ctx[key] = invalid;
      const marker = {};
      try { ctx[key] = {toString() {throw marker;}}; throw Error(key); }
      catch (e) { if (e !== marker) throw e; }
      if (ctx[key] !== token) throw Error(key + ' invalid assignment');
    }
    ctx.restore();
    for (const [key, initial] of settings) if (ctx[key] !== initial) throw Error(key + ' restore');
  }
  return true;
})()
"#,
        )
        .expect("canvas text style enum setters validate and restore drawing state");
    assert_eq!(result, "true");
}

#[test]
fn create_image_bitmap_converts_options_before_reading_pixels() {
    let mut vm = new_storage_test_vm("https://bitmap-options.test/");
    vm.exec(
        r#"
        const image = new ImageData(1, 1), marker = {}, reads = [];
        const options = new Proxy({}, { get(_, key) {
            reads.push(key);
            if (key === "imageOrientation") throw marker;
        }});
        const observe = p => p.then(() => "resolved", e => e === marker ? "marker" : e.name);
        Promise.all([
            observe(createImageBitmap(image, 0, 0, 1, 1, options)),
            observe(createImageBitmap(new Blob(), options)),
            observe(createImageBitmap({}, options)),
            observe(createImageBitmap(image, {imageOrientation: "invalid"})),
        ]).then(results => globalThis.bitmapOptions = [results, reads]);
        "#,
        None,
    )
    .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(bitmapOptions)").unwrap(),
        r#"[["marker","marker","TypeError","TypeError"],["colorSpaceConversion","imageOrientation","colorSpaceConversion","imageOrientation"]]"#
    );
}

#[test]
fn canvas_html_and_offscreen_draw_with_modern_fill_and_stroke_colors() {
    let mut vm = new_storage_test_vm("https://canvas-css-colors.test/");
    let result = vm
        .eval(
            r#"
(() => {
  for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(8, 8)]) {
    canvas.width = canvas.height = 8;
    const ctx = canvas.getContext('2d');
    ctx.lineWidth = 2;
    const pixel = (x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data);
    for (const [color, expected] of [
      ['oklch(0.5 0 0)', [99, 99, 99, 255]],
      ['hsl(120 100% 50%)', [0, 255, 0, 255]],
      ['CanvasText', [0, 0, 0, 255]],
      ['currentcolor', [0, 0, 0, 255]],
      ['color(srgb 1 0 0 / 0.5)', [255, 0, 0, 128]],
      ['color-mix(in srgb, red 50%, blue 50%)', [128, 0, 128, 255]],
    ]) {
      ctx.fillStyle = 'black';
      ctx.strokeStyle = 'black';
      ctx.fillStyle = color;
      ctx.strokeStyle = color;
      const style = ctx.fillStyle;
      if (ctx.strokeStyle !== style) throw new Error('stroke color differs');
      for (const invalid of ['oklch(invalid)', 'light-dark(red, blue)',
                             'currentcolour', 'rgb(1, 2, 3, 1, 0)', 'rgb(50%, 0, 0)']) {
        ctx.fillStyle = invalid;
        ctx.strokeStyle = invalid;
        if (ctx.fillStyle !== style || ctx.strokeStyle !== style) {
          throw new Error("invalid assignment changed the style: " + invalid);
        }
      }
      ctx.clearRect(0, 0, 8, 8);
      ctx.fillRect(0, 0, 1, 1);
      ctx.strokeRect(2, 2, 4, 4);
      for (const rgba of [pixel(0, 0), pixel(4, 2)]) {
        if (rgba.some((value, index) => Math.abs(value - expected[index]) > 1)) {
          throw new Error(color + ': ' + rgba + ' != ' + expected);
        }
      }
    }

    ctx.clearRect(0, 0, 8, 8);
    ctx.fillStyle = 'color(srgb 1 0 0 / 0.1)';
    ctx.globalAlpha = 0.6;
    ctx.fillRect(0, 0, 1, 1);
    if (pixel(0, 0)[3] !== 15) throw new Error('alpha was quantized before drawing');
  }
  return 'ok';
})()
"#,
        )
        .expect("HTML and OffscreenCanvas should draw with modern CSS colors");
    assert_eq!(result, "ok");
}

#[test]
fn canvas_style_getters_keep_modern_color_spaces_and_precision() {
    let mut vm = new_storage_test_vm("https://canvas-color-serialization.test/");
    let result = vm
        .eval(
            r##"
(() => {
  for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
    const ctx = canvas.getContext('2d');
    for (const [input, expected] of [
      ['rgb(1, 2, 3)', '#010203'],
      ['rgb(1 2 3)', '#010203'],
      ['#ff000080', 'rgba(255, 0, 0, 0.5)'],
      ['rgba(255, 0, 0, 0.9999)', 'rgba(255, 0, 0, 0.9999)'],
      ['lab(29% 39 20)', 'lab(29 39 20)'],
      ['oklch(0.543218 0.12 33.25)', 'oklch(0.543218 0.12 33.25)'],
      ['color(srgb 1 0 0 / 0.5)', 'color(srgb 1 0 0 / 0.5)'],
      ['color-mix(in srgb, red 50%, blue 50%)', 'color(srgb 0.5 0 0.5)'],
      ['color(display-p3 1 0.25 0 / 0.1234567)', 'color(display-p3 1 0.25 0 / 0.123457)'],
      ['rgb(none 0 0)', 'color(srgb none 0 0)'],
      ['hsl(none 20% 30% / none)', 'hsl(none 20% 30% / none)'],
    ]) {
      ctx.fillStyle = input;
      ctx.strokeStyle = input;
      if (ctx.fillStyle !== expected || ctx.strokeStyle !== expected) {
        throw new Error(input + ': ' + [ctx.fillStyle, ctx.strokeStyle] + ' != ' + expected);
      }
    }
    canvas.width = canvas.width;
    if (ctx.fillStyle !== '#000000' || ctx.strokeStyle !== '#000000') {
      throw new Error('resizing did not reset both colors');
    }
  }
  return 'ok';
})()
"##,
        )
        .expect("Canvas getters should serialize typed colors");
    assert_eq!(result, "ok");
}

#[test]
fn canvas_styles_round_trip_hsl_and_hwb_with_non_finite_components() {
    let mut vm = new_storage_test_vm("https://canvas-color-round-trip.test/");
    let result = vm
        .eval(
            r#"
(() => {
  for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
    const ctx = canvas.getContext('2d');
    for (const [input, expected] of [
      ['hsl(from red none calc(infinity * 1%) 50%)',
       'hsl(none calc(infinity * 1%) 50%)'],
      ['hwb(from red none calc(infinity * 1%) 20%)',
       'hwb(none calc(infinity * 1%) 20%)'],
      ['hwb(from red 120 none calc(-infinity * 1%) / 0.5)',
       'hwb(120 none calc(-infinity * 1%) / 0.5)'],
      ['hsl(120 none calc(NaN * 1%))', 'hsl(120 none calc(NaN * 1%))'],
      ['hwb(calc(infinity) 10% none)', 'hwb(calc(NaN) 10% none)'],
      ['hsl(from red none 125% 30% / none)', 'hsl(none 125% 30% / none)'],
      ['hsl(from red 120 none 125% / 0.5)', 'hsl(120 none 125% / 0.5)'],
      ['hsl(from red 120 -25% none)', 'hsl(from black 120 -25% none)'],
    ]) {
      for (const property of ['fillStyle', 'strokeStyle']) {
        ctx[property] = 'white';
        ctx[property] = input;
        const serialized = ctx[property];
        if (serialized !== expected) {
          throw new Error(property + ' serialized ' + input + ' as ' + serialized);
        }
        ctx[property] = 'white';
        ctx[property] = serialized;
        if (ctx[property] !== serialized) {
          throw new Error(property + ' reparsed ' + serialized + ' as ' + ctx[property]);
        }
      }
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("Canvas HSL and HWB styles should round-trip through CSS strings");
    assert_eq!(result, "ok");
}

#[test]
fn window_webgl_members_check_their_own_interface() {
    if crate::context_bootstrap::canvas::native_webgl_enabled() {
        return;
    }
    let mut vm = new_storage_html_test_vm("https://webgl-receivers.test/");
    vm.eval(
        r#"
        const gl = document.createElement('canvas').getContext('webgl');
        const gl2 = new OffscreenCanvas(4, 4).getContext('webgl2');
    "#,
    )
    .unwrap();
    let result = vm
        .eval(include_str!("../../../tests/fixtures/webgl-receivers.js"))
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn webgl_contexts_expose_their_canvas_as_a_read_only_prototype_attribute() {
    let mut vm = new_storage_html_test_vm("https://webgl-canvas-owner.test/");
    let result = vm.eval(r##"
        (() => {
            for (const [kind, Ctor] of [['webgl', WebGLRenderingContext], ['webgl2', WebGL2RenderingContext]]) {
              const d = Object.getOwnPropertyDescriptor(Ctor.prototype, 'canvas');
              if (!d || typeof d.get !== 'function' || d.set || !d.enumerable || !d.configurable) return 'descriptor';
              try { d.get.call({}); return 'brand'; } catch (e) { if (!(e instanceof TypeError)) return 'error'; }
              for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
                const gl = canvas.getContext(kind);
                if (!gl) continue;
                if (Object.hasOwn(gl, 'canvas') || gl.canvas !== canvas || d.get.call(gl) !== canvas) return kind;
                if (Reflect.set(gl, 'canvas', {}) || gl.canvas !== canvas) return 'write';
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn webgl_viewport_state_matches_chromium_on_html_and_offscreen_contexts() {
    let mut vm = new_storage_test_vm("https://webgl-viewport.test/");
    let result = vm
        .eval(include_str!("../../../tests/fixtures/webgl-viewport.js"))
        .expect("WebGL viewport state matrix should pass");
    assert_eq!(
        result,
        r#"["html:webgl","offscreen:webgl","html:webgl2","offscreen:webgl2"]"#
    );
}

#[test]
fn webgl_context_exposes_context_attributes_and_loss_state() {
    let mut vm = new_storage_test_vm("https://webgl-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl');
  if (!gl) {
    return 'missing';
  }
  const attrs = gl.getContextAttributes();
  return [
    typeof gl.getContextAttributes,
    typeof gl.isContextLost,
    typeof attrs,
    attrs && attrs.alpha,
    attrs && attrs.antialias,
    attrs && attrs.powerPreference,
    gl.isContextLost(),
  ].join('|');
})()
"#,
        )
        .expect("webgl compatibility surface should be readable");

    assert_eq!(result, "function|function|object|true|true|default|false");
}

#[test]
fn webgl2_context_matches_the_chromium_interface_and_canvas_acquisition_shape() {
    let mut vm = new_storage_test_vm("https://webgl2-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const caughtName = callback => {
    try {
      callback();
      return 'none';
    } catch (error) {
      return error.name;
    }
  };
  const constructor = WebGL2RenderingContext;
  const descriptor = Object.getOwnPropertyDescriptor(window, 'WebGL2RenderingContext');
  const canvas = document.createElement('canvas');
  const context = canvas.getContext('webgl2');
  return JSON.stringify({
    global: [
      typeof constructor,
      constructor.name,
      constructor.length,
      descriptor.enumerable,
      descriptor.configurable,
      descriptor.writable,
      caughtName(() => constructor()),
      caughtName(() => new constructor()),
    ],
    context: [
      Object.prototype.toString.call(context),
      context.constructor.name,
      context instanceof WebGL2RenderingContext,
      context instanceof WebGLRenderingContext,
      Object.getPrototypeOf(context) === WebGL2RenderingContext.prototype,
      canvas.getContext('webgl2') === context,
      canvas.getContext('webgl') === null,
      document.createElement('canvas').getContext('WebGL2') === null,
    ],
    prototypeMethods: [
      'bufferData',
      'getExtension',
      'getParameter',
      'getShaderPrecisionFormat',
      'getSupportedExtensions',
      'readPixels',
    ].map(name => [
      name,
      typeof WebGL2RenderingContext.prototype[name],
      Object.hasOwn(WebGL2RenderingContext.prototype, name),
    ]),
  });
})()
"#,
        )
        .expect("WebGL2 interface and canvas acquisition surface should evaluate");

    assert_eq!(
        result,
        r#"{"global":["function","WebGL2RenderingContext",0,false,true,true,"TypeError","TypeError"],"context":["[object WebGL2RenderingContext]","WebGL2RenderingContext",true,false,true,true,true,true],"prototypeMethods":[["bufferData","function",true],["getExtension","function",true],["getParameter","function",true],["getShaderPrecisionFormat","function",true],["getSupportedExtensions","function",true],["readPixels","function",true]]}"#
    );
}

#[cfg(not(feature = "webgl"))]
#[test]
fn webgl2_exposes_query_and_framebuffer_compatibility_without_a_rendering_backend() {
    let mut vm = new_storage_test_vm("https://webgl2-query-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const gl = document.createElement('canvas').getContext('webgl2');
  const samples = gl.getInternalformatParameter(gl.RENDERBUFFER, gl.RGBA8, gl.SAMPLES);
  const framebuffer = gl.createFramebuffer();
  const renderbuffer = gl.createRenderbuffer();
  gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
  gl.bindRenderbuffer(gl.RENDERBUFFER, renderbuffer);
  gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA8, 4, 4);
  gl.framebufferRenderbuffer(
    gl.FRAMEBUFFER,
    gl.COLOR_ATTACHMENT0,
    gl.RENDERBUFFER,
    renderbuffer,
  );
  const framebufferStatus = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
  gl.deleteRenderbuffer(renderbuffer);
  gl.deleteFramebuffer(framebuffer);
  const loseContext = gl.getExtension('WEBGL_lose_context');

  return JSON.stringify({
    constants: [
      gl.IMPLEMENTATION_COLOR_READ_FORMAT,
      gl.IMPLEMENTATION_COLOR_READ_TYPE,
      gl.RENDERBUFFER,
      gl.SAMPLES,
      gl.RGBA8,
      gl.FRAMEBUFFER,
      gl.COLOR_ATTACHMENT0,
      gl.FRAMEBUFFER_COMPLETE,
    ],
    parameters: [
      gl.getParameter(gl.IMPLEMENTATION_COLOR_READ_FORMAT),
      gl.getParameter(gl.IMPLEMENTATION_COLOR_READ_TYPE),
      gl.getParameter(gl.MAX_3D_TEXTURE_SIZE),
      gl.getParameter(gl.VERSION),
      gl.getParameter(gl.SHADING_LANGUAGE_VERSION),
    ],
    internalFormat: [
      Object.prototype.toString.call(samples),
      Array.from(samples),
    ],
    colors: [gl.drawingBufferColorSpace, gl.unpackColorSpace],
    framebuffer: [
      Object.prototype.toString.call(framebuffer),
      Object.prototype.toString.call(renderbuffer),
      framebufferStatus,
    ],
    extensions: [
      gl.getSupportedExtensions().includes('WEBGL_lose_context'),
      typeof loseContext.loseContext,
      typeof loseContext.restoreContext,
    ],
  });
})()
"#,
        )
        .expect("WebGL2 query and framebuffer compatibility surface should evaluate");

    assert_eq!(
        result,
        r#"{"constants":[35739,35738,36161,32937,32856,36160,36064,36053],"parameters":[6408,5121,2048,"WebGL 2.0 (OpenGL ES 3.0 Chromium)","WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)"],"internalFormat":["[object Int32Array]",[4]],"colors":["srgb","srgb"],"framebuffer":["[object WebGLFramebuffer]","[object WebGLRenderbuffer]",36053],"extensions":[true,"function","function"]}"#
    );
}

// A real uniform location requires a linked program with active uniforms.
const TEST_WEBGL_PROGRAM: &str = r#"
function testProgram(gl) {
    const program = gl.createProgram();
    function attach(type, source) {
        const shader = gl.createShader(type);
        gl.shaderSource(shader, source);
        gl.compileShader(shader);
        gl.attachShader(program, shader);
    }
    attach(gl.VERTEX_SHADER, 'uniform vec3 vector; uniform vec4 color; void main() { gl_Position = color + vec4(vector,1.); }');
    attach(gl.FRAGMENT_SHADER, 'precision mediump float; void main() { gl_FragColor = vec4(1.); }');
    gl.linkProgram(program);
    gl.useProgram(program);
    return program;
}
"#;

#[test]
fn webgl_handle_objects_use_chromium_illegal_constructors_and_prototype_hierarchy() {
    let mut vm = new_storage_test_vm("https://webgl-handle-constructors.test/");
    vm.eval(TEST_WEBGL_PROGRAM).unwrap();

    let result = vm
        .eval(
            r#"
(() => {
  const gl = document.createElement('canvas').getContext('webgl');
  const gl2 = document.createElement('canvas').getContext('webgl2');
  const handles = [
    ['WebGLBuffer', gl.createBuffer(), 'WebGLObject'],
    ['WebGLFramebuffer', gl2.createFramebuffer(), 'WebGLObject'],
    ['WebGLProgram', gl.createProgram(), 'WebGLObject'],
    ['WebGLRenderbuffer', gl2.createRenderbuffer(), 'WebGLObject'],
    ['WebGLShader', gl.createShader(gl.VERTEX_SHADER), 'WebGLObject'],
    ['WebGLUniformLocation', gl.getUniformLocation(testProgram(gl), 'color'), 'Object'],
  ];
  const caughtName = callback => {
    try {
      callback();
      return 'none';
    } catch (error) {
      return error.name;
    }
  };
  return JSON.stringify({
    webglObject: [
      typeof WebGLObject,
      WebGLObject.name,
      WebGLObject.length,
      caughtName(() => WebGLObject()),
      caughtName(() => new WebGLObject()),
      Object.prototype.toString.call(WebGLObject.prototype),
    ],
    handles: handles.map(([name, handle, parent]) => {
      const constructor = globalThis[name];
      return [
        name,
        typeof constructor,
        constructor.name,
        constructor.length,
        caughtName(() => constructor()),
        caughtName(() => new constructor()),
        handle instanceof constructor,
        Object.prototype.toString.call(handle),
        Object.getPrototypeOf(constructor.prototype) === globalThis[parent].prototype,
      ];
    }),
  });
})()
"#,
        )
        .expect("WebGL handle constructor surface should evaluate");

    assert_eq!(
        result,
        r#"{"webglObject":["function","WebGLObject",0,"TypeError","TypeError","[object WebGLObject]"],"handles":[["WebGLBuffer","function","WebGLBuffer",0,"TypeError","TypeError",true,"[object WebGLBuffer]",true],["WebGLFramebuffer","function","WebGLFramebuffer",0,"TypeError","TypeError",true,"[object WebGLFramebuffer]",true],["WebGLProgram","function","WebGLProgram",0,"TypeError","TypeError",true,"[object WebGLProgram]",true],["WebGLRenderbuffer","function","WebGLRenderbuffer",0,"TypeError","TypeError",true,"[object WebGLRenderbuffer]",true],["WebGLShader","function","WebGLShader",0,"TypeError","TypeError",true,"[object WebGLShader]",true],["WebGLUniformLocation","function","WebGLUniformLocation",0,"TypeError","TypeError",true,"[object WebGLUniformLocation]",true]]}"#
    );
}

#[test]
fn context_constructors_are_illegal_while_getcontext_still_builds_instances() {
    let mut vm = new_storage_test_vm("https://context-constructor-misuse.test/");

    let misuse = vm
        .eval(
            r#"
(() => {
  const message = callback => {
    try {
      callback();
      return 'no error';
    } catch (error) {
      return String(error);
    }
  };
  const names = [
    'WebGLRenderingContext',
    'WebGL2RenderingContext',
    'CanvasRenderingContext2D',
    'OffscreenCanvasRenderingContext2D',
  ];
  return names.flatMap(name => [
    name,
    message(() => globalThis[name]()),
    message(() => new globalThis[name]()),
    message(() => Reflect.construct(globalThis[name], [], Object)),
  ]).join('\n');
})()
"#,
        )
        .expect("context constructor misuse should evaluate");

    let mut expected = String::new();
    for name in [
        "WebGLRenderingContext",
        "WebGL2RenderingContext",
        "CanvasRenderingContext2D",
        "OffscreenCanvasRenderingContext2D",
    ] {
        expected.push_str(&format!(
            "{name}\n\
             TypeError: Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function.\n\
             TypeError: Failed to construct '{name}': Illegal constructor\n\
             TypeError: Failed to construct '{name}': Illegal constructor\n"
        ));
    }
    assert_eq!(misuse, expected.trim_end());

    assert_eq!(
        vm.eval(
            r#"
(() => {
  const gl = document.createElement('canvas').getContext('webgl');
  const rendererInfo = gl.getExtension('WEBGL_debug_renderer_info');
  const loseContext = gl.getExtension('WEBGL_lose_context');
  const offscreen = new OffscreenCanvas(4, 3);
  return JSON.stringify([
    gl instanceof WebGLRenderingContext,
    Object.prototype.toString.call(gl),
    gl.getParameter(gl.VERSION).startsWith('WebGL 1.0'),
    Object.prototype.toString.call(rendererInfo),
    !('WEBGL_debug_renderer_info' in window) && !('WEBGL_lose_context' in window) &&
      rendererInfo.constructor === Object && loseContext.constructor === Object,
    rendererInfo.UNMASKED_VENDOR_WEBGL,
    Object.prototype.toString.call(loseContext),
    typeof loseContext.restoreContext,
    document.createElement('canvas').getContext('2d') instanceof CanvasRenderingContext2D,
    offscreen.getContext('2d') instanceof OffscreenCanvasRenderingContext2D,
    new OffscreenCanvas(4, 3).getContext('webgl') instanceof WebGLRenderingContext,
  ]);
})()
"#,
        )
        .unwrap(),
        r#"[true,"[object WebGLRenderingContext]",true,"[object WEBGL_debug_renderer_info]",true,37445,"[object WEBGL_lose_context]","function",true,true,true]"#
    );
}

#[test]
fn canvas_factories_use_the_receivers_realm_after_constructor_replacement() {
    let mut vm = new_storage_test_vm("https://canvas-context-realm.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  document.appendChild(document.createElement('html')).appendChild(frame);
  const child = frame.contentWindow;
  const canvas = child.document.createElement('canvas');
  const offscreen = new child.OffscreenCanvas(2, 2);
  const constructors = [child.CanvasRenderingContext2D, child.OffscreenCanvasRenderingContext2D];
  const childPattern = child.CanvasPattern;
  const outer = [CanvasRenderingContext2D, OffscreenCanvasRenderingContext2D];
  for (const ctor of [...constructors, childPattern]) {
    Object.defineProperty(child, ctor.name, {get() { throw Error('public lookup'); }});
  }
  const contexts = [
    HTMLCanvasElement.prototype.getContext.call(canvas, '2d'),
    OffscreenCanvas.prototype.getContext.call(offscreen, '2d')
  ];
  return contexts.every((ctx, i) => {
    const ctor = constructors[i];
    if (Object.getPrototypeOf(ctx) !== ctor.prototype || ctx.globalAlpha !== 1) return false;
    ctx.fillRect(0, 0, 1, 1);
    if (ctx.getImageData(0, 0, 1, 1).data[3] !== 255) return false;
    const pattern = outer[i].prototype.createPattern.call(ctx, offscreen, 'repeat');
    if (Object.getPrototypeOf(pattern) !== childPattern.prototype) return false;
    ctx.fillStyle = pattern;
    if (ctx.fillStyle !== pattern) return false;
    try {
      ctor.prototype.fillRect.call(Object.create(ctor.prototype), 0, 0, 1, 1);
      return false;
    } catch (e) {
      return e.name === 'TypeError';
    }
  });
})()
"#,
        )
        .expect("context allocation should use the canvas realm");
    assert_eq!(result, "true");
}

#[cfg(not(feature = "webgl"))]
#[test]
fn webgl_fingerprint_pipeline_methods_are_available() {
    let mut vm = new_storage_test_vm("https://webgl-fingerprint-pipeline.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl');
  const buffer = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-.2, -.9, 0, .4, -.26, 0]), gl.STATIC_DRAW);
  buffer.itemSize = 3;
  buffer.numItems = 2;

  const program = gl.createProgram();
  const vertex = gl.createShader(gl.VERTEX_SHADER);
  const fragment = gl.createShader(gl.FRAGMENT_SHADER);
  gl.shaderSource(vertex, 'attribute vec2 attrVertex; void main(){ gl_Position=vec4(attrVertex,0,1); }');
  gl.shaderSource(fragment, 'precision mediump float; void main(){ gl_FragColor=vec4(0,0,0,1); }');
  gl.compileShader(vertex);
  gl.compileShader(fragment);
  gl.attachShader(program, vertex);
  gl.attachShader(program, fragment);
  gl.linkProgram(program);
  gl.useProgram(program);

  const attrib = gl.getAttribLocation(program, 'attrVertex');
  const uniform = gl.getUniformLocation(program, 'uniformOffset');
  gl.enableVertexAttribArray(attrib);
  gl.vertexAttribPointer(attrib, buffer.itemSize, gl.FLOAT, false, 0, 0);
  gl.uniform2f(uniform, 1, 1);
  gl.clearColor(0, 0, 0, 1);
  gl.enable(gl.DEPTH_TEST);
  gl.depthFunc(gl.LEQUAL);
  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
  gl.drawArrays(gl.TRIANGLE_STRIP, 0, buffer.numItems);

  const line = gl.getParameter(gl.ALIASED_LINE_WIDTH_RANGE);
  const viewport = gl.getParameter(gl.MAX_VIEWPORT_DIMS);
  const precision = gl.getShaderPrecisionFormat(gl.VERTEX_SHADER, gl.HIGH_FLOAT);
  const desc = Object.getOwnPropertyDescriptor(WebGLRenderingContext.prototype, 'ARRAY_BUFFER');
  const ownerDataUrl = gl.canvas && gl.canvas.toDataURL();

  return JSON.stringify({
    methods: [
      typeof gl.createBuffer,
      typeof gl.bufferData,
      typeof gl.createProgram,
      typeof gl.createShader,
      typeof gl.getShaderPrecisionFormat
    ],
    handles: [
      typeof buffer,
      typeof program,
      typeof vertex,
      typeof uniform
    ],
    attrib,
    constants: [
      gl.ARRAY_BUFFER,
      gl.STATIC_DRAW,
      gl.VERTEX_SHADER,
      gl.FRAGMENT_SHADER,
      gl.TRIANGLE_STRIP
    ],
    descriptor: [desc.value, desc.enumerable, desc.writable, desc.configurable],
    ownerCanvas: {
      same: gl.canvas === canvas,
      own: Object.hasOwn(gl, 'canvas'),
      dataUrl: typeof ownerDataUrl,
      hashTail: ownerDataUrl.substr(ownerDataUrl.length - 6, 6)
    },
    parameters: {
      line: [line[0], line[1]],
      viewport: [viewport[0], viewport[1]],
      redBits: gl.getParameter(gl.RED_BITS),
      vendor: gl.getParameter(gl.VENDOR),
      version: gl.getParameter(gl.VERSION),
      missing: gl.getParameter(0xffffffff)
    },
    precision: {
      precision: precision.precision,
      rangeMin: precision.rangeMin,
      rangeMax: precision.rangeMax
    },
    shaderStatus: gl.getShaderParameter(vertex, 0),
    programStatus: gl.getProgramParameter(program, gl.LINK_STATUS),
    shaderLog: gl.getShaderInfoLog(vertex),
    error: gl.getError()
  });
})()
"#,
        )
        .expect("WebGL fingerprint pipeline should evaluate");

    assert_eq!(
        result,
        r#"{"methods":["function","function","function","function","function"],"handles":["object","object","object","object"],"attrib":0,"constants":[34962,35044,35633,35632,5],"descriptor":[34962,true,false,false],"ownerCanvas":{"same":true,"own":false,"dataUrl":"string","hashTail":"SuQmCC"},"parameters":{"line":[1,1],"viewport":[8192,8192],"redBits":8,"vendor":"","version":"WebGL 1.0","missing":null},"precision":{"precision":23,"rangeMin":127,"rangeMax":127},"shaderStatus":true,"programStatus":true,"shaderLog":"","error":0}"#
    );
}

#[test]
fn webgl_state_queries_track_setters_on_html_and_offscreen_contexts() {
    let mut vm = new_storage_test_vm("https://webgl-state.test/");
    let result = vm
        .eval(include_str!("../../../tests/fixtures/webgl-state.js"))
        .expect("WebGL compatibility state matrix should pass");
    assert_eq!(
        result,
        r#"["html:webgl","offscreen:webgl","html:webgl2","offscreen:webgl2"]"#
    );
}

#[cfg(not(feature = "webgl"))]
#[test]
fn webgl_program_reflection_returns_counts_and_empty_active_info() {
    let mut vm = new_storage_test_vm("https://webgl-program-reflection.test/");
    let result = vm
        .eval(
            r#"(() => {
              for (const kind of ['webgl', 'webgl2']) {
                for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(1, 1)]) {
                  const gl = canvas.getContext(kind);
                  const program = gl.createProgram();
                  gl.linkProgram(program);
                  const check = (condition, message) => { if (!condition) throw Error(`${kind}: ${message}`); };
                  check(gl.ACTIVE_ATTRIBUTES === 0x8B89 && gl.ACTIVE_UNIFORMS === 0x8B86, 'count constants');
                  check(gl.getProgramParameter(program, gl.ACTIVE_ATTRIBUTES) === 0, 'numeric attribute count');
                  check(gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS) === 0, 'numeric uniform count');
                  check(gl.getProgramParameter(program, gl.LINK_STATUS) === true, 'boolean link status');
                  for (const name of ['getActiveAttrib', 'getActiveUniform']) {
                    check(gl[name].length === 2, `${name} length`);
                    check(gl[name](program, 0) === null, `${name} empty reflection`);
                    check(gl.getError() === gl.INVALID_VALUE, `${name} index error`);
                    for (const args of [[{}, 0], [program], [program, Symbol()]]) {
                      let error; try { gl[name](...args); } catch (caught) { error = caught; }
                      check(error instanceof TypeError, `${name} WebIDL conversion`);
                    }
                  }
                  check(gl.getProgramParameter(program, 0xFFFFFFFF) === null, 'invalid query result');
                  check(gl.getError() === gl.INVALID_ENUM, 'invalid query error');
                  let error; try { gl.getProgramParameter({}, gl.LINK_STATUS); } catch (caught) { error = caught; }
                  check(error instanceof TypeError, 'program brand');
                  check(gl.getError() === gl.NO_ERROR, 'WebIDL conversion does not set GL error');
                }
              }
              return 'ok';
            })()"#,
        )
        .expect("the compatibility context has no active shader variables");
    assert_eq!(result, "ok");
}

#[test]
fn webgl_renderer_initialization_uses_native_resource_handles() {
    let mut vm = new_storage_test_vm("https://webgl-renderer-initialization.test/");
    vm.eval(TEST_WEBGL_PROGRAM).unwrap();
    let result = vm
        .eval(
            r#"(() => {
              for (const kind of ['webgl', 'webgl2']) {
                for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(1, 1)]) {
                  const gl = canvas.getContext(kind);
                  const check = (condition, message) => { if (!condition) throw Error(`${kind}: ${message}`); };
                  // texImage2D's shortest overload takes a TexImageSource;
                  // its public length is six even when uploading nine arguments.
                  check(gl.texImage2D.length === 6, 'texture upload overload length');
                  const texture = gl.createTexture();
                  check(texture instanceof WebGLTexture && texture instanceof WebGLObject, 'texture brand');
                  check(Object.getPrototypeOf(texture) === WebGLTexture.prototype, 'texture prototype');
                  check(Object.getOwnPropertyNames(texture).length === 0, 'texture state is private');
                  gl.bindTexture(gl.TEXTURE_2D, texture);
                  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
                  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
                  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
                  gl.clearColor(0, 0, 0, 1);
                  gl.clearDepth(1);
                  gl.clearStencil(0);
                  gl.enable(gl.DEPTH_TEST);
                  gl.depthFunc(gl.LEQUAL);
                  gl.depthMask(true);
                  gl.frontFace(gl.CCW);
                  gl.cullFace(gl.BACK);
                  gl.enable(gl.CULL_FACE);
                  gl.disable(gl.STENCIL_TEST);
                  gl.disable(gl.POLYGON_OFFSET_FILL);
                  gl.disable(gl.SAMPLE_ALPHA_TO_COVERAGE);
                  gl.colorMask(true, true, true, true);
                  gl.stencilMask(0xFFFFFFFF);
                  gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT | gl.STENCIL_BUFFER_BIT);
                  if (kind === 'webgl2') {
                    gl.bindTexture(gl.TEXTURE_3D, gl.createTexture());
                    gl.texImage3D(gl.TEXTURE_3D, 0, gl.RGBA, 1, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
                    const vao = gl.createVertexArray();
                    check(vao instanceof WebGLVertexArrayObject && vao instanceof WebGLObject, 'vertex array brand');
                    gl.bindVertexArray(vao);
                    testProgram(gl);
                    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
                    gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0, 1, 2]), gl.STATIC_DRAW);
                    gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0);
                    gl.bindVertexArray(null);
                    gl.deleteVertexArray(vao);
                  } else {
                    check(gl.createVertexArray === undefined && gl.texImage3D === undefined, 'WebGL 2 methods stay versioned');
                  }
                  check(gl.getError() === gl.NO_ERROR, 'renderer initialization');
                }
              }
              return 'ok';
            })()"#,
        )
        .expect("renderer startup and no-raster draw operations should be callable");
    assert_eq!(result, "ok");
}

#[test]
fn webgl_renderer_methods_apply_webidl_argument_conversion() {
    let mut vm = new_storage_test_vm("https://webgl-arguments.test/");
    let result = vm
        .eval(include_str!("../../../tests/fixtures/webgl-arguments.js"))
        .expect("WebGL compatibility methods should enforce the WebIDL boundary");
    assert_eq!(result, "ok");
}

#[test]
fn webgl_shader_pipeline_cleanup_and_uniform_methods_are_available() {
    let mut vm = new_storage_test_vm("https://webgl-shader-pipeline.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl');
  const program = gl.createProgram();
  const vertex = gl.createShader(gl.VERTEX_SHADER);
  const fragment = gl.createShader(gl.FRAGMENT_SHADER);
  gl.shaderSource(vertex, 'attribute vec2 position; void main(){ gl_Position=vec4(position,0,1); }');
  gl.shaderSource(fragment, 'precision mediump float; void main(){ gl_FragColor=vec4(0,0,0,1); }');
  gl.compileShader(vertex);
  gl.compileShader(fragment);
  gl.attachShader(program, vertex);
  gl.attachShader(program, fragment);

  const returns = [
    gl.deleteShader(vertex),
    gl.deleteShader(fragment)
  ];
  gl.linkProgram(program);

  const uniform = gl.getUniformLocation(program, 'resolution');
  returns.push(gl.uniform2fv(uniform, new Float32Array([300, 150])));
  returns.push(gl.uniform1f(uniform, 1));

  const status = [
    gl.getShaderParameter(vertex, gl.COMPILE_STATUS),
    gl.getProgramParameter(program, gl.LINK_STATUS)
  ];
  returns.push(gl.deleteProgram(program));

  const methodNames = ['deleteShader', 'deleteProgram', 'uniform2fv', 'uniform1f'];
  return JSON.stringify({
    methods: methodNames.map(name => [
      name,
      typeof gl[name],
      gl[name].length,
      Object.hasOwn(WebGLRenderingContext.prototype, name)
    ]),
    constants: [gl.COMPILE_STATUS, gl.LINK_STATUS],
    status,
    returns: returns.map(value => value === undefined)
  });
})()
"#,
        )
        .expect("WebGL shader pipeline cleanup and uniform methods should evaluate");

    assert_eq!(
        result,
        r#"{"methods":[["deleteShader","function",1,true],["deleteProgram","function",1,true],["uniform2fv","function",2,true],["uniform1f","function",2,true]],"constants":[35713,35714],"status":[true,true],"returns":[true,true,true,true,true]}"#
    );
}

#[test]
fn webgl_vector_uniforms_and_buffer_cleanup_share_webidl_bindings() {
    let mut vm = new_storage_test_vm("https://webgl-vector-uniforms.test/");
    vm.eval(TEST_WEBGL_PROGRAM).unwrap();
    let result = vm
        .eval(
            r#"(() => {
                const throwsTypeError = action => {
                    try { action(); } catch (error) { return error.name === 'TypeError'; }
                    return false;
                };
                const checks = [];
                for (const makeCanvas of [() => document.createElement('canvas'), () => new OffscreenCanvas(1, 1)]) {
                    for (const kind of ['webgl', 'webgl2']) {
                        const gl = makeCanvas().getContext(kind);
                        const program = testProgram(gl);
                        const location = gl.getUniformLocation(program, 'color');
                        const vector = gl.getUniformLocation(program, 'vector');
                        const prototype = Object.getPrototypeOf(gl);
                        let conversions = 0;
                        const component = { valueOf() { conversions++; return 0.5; } };
                        checks.push(
                            Object.hasOwn(prototype, 'uniform3f') && gl.uniform3f.length === 4,
                            Object.hasOwn(prototype, 'uniform4f') && gl.uniform4f.length === 5,
                            Object.hasOwn(prototype, 'deleteBuffer') && gl.deleteBuffer.length === 1,
                            gl.uniform3f(vector, NaN, Infinity, 1) === undefined,
                            gl.uniform4f(location, component, 0, 0, 1) === undefined,
                            gl.uniform4f(null, component, 0, 0, 1) === undefined,
                            conversions === 2,
                            gl.deleteBuffer(gl.createBuffer()) === undefined,
                            gl.deleteBuffer(null) === undefined,
                            throwsTypeError(() => gl.uniform4f(location, 0, 0, 1)),
                            throwsTypeError(() => gl.uniform3f({}, 0, 0, 0)),
                            throwsTypeError(() => gl.uniform4f(location, Symbol(), 0, 0, 1)),
                            throwsTypeError(() => prototype.uniform4f.call({}, location, 0, 0, 0, 1)),
                            throwsTypeError(() => gl.deleteBuffer(location)),
                            gl.getError() === gl.NO_ERROR
                        );
                    }
                }
                return JSON.stringify(checks.flatMap((passed, index) => passed ? [] : [index]));
            })()"#,
        )
        .expect("WebGL uniform and cleanup methods should be callable on both context types");
    assert_eq!(result, "[]");
}

#[test]
fn webgl_handle_placeholders_use_declared_private_state() {
    let mut vm = new_storage_test_vm("https://webgl-handle-placeholders.test/");
    vm.eval(TEST_WEBGL_PROGRAM).unwrap();

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl');
  const buffer = gl.createBuffer();
  const program = gl.createProgram();
  const shader = gl.createShader(gl.VERTEX_SHADER);
  const uniform = gl.getUniformLocation(testProgram(gl), 'color');
  const handles = [buffer, program, shader, uniform];

  const internalNames = value => Object.getOwnPropertyNames(value)
    .filter(name => name.startsWith('__moli'))
    .sort();
  const namesBefore = handles.map(internalNames);
  Object.prototype.__moliWebGlHandleKind = 'prototype-spoof';
  for (const handle of handles) {
    handle.__moliWebGlHandleKind = 'own-spoof';
  }
  const tags = handles.map(handle => Object.prototype.toString.call(handle));
  const namesAfter = handles.map(internalNames);
  delete Object.prototype.__moliWebGlHandleKind;

  return JSON.stringify({ tags, namesBefore, namesAfter });
})()
"#,
        )
        .expect("WebGL handle declarations should evaluate");

    assert_eq!(
        result,
        r#"{"tags":["[object WebGLBuffer]","[object WebGLProgram]","[object WebGLShader]","[object WebGLUniformLocation]"],"namesBefore":[[],[],[],[]],"namesAfter":[["__moliWebGlHandleKind"],["__moliWebGlHandleKind"],["__moliWebGlHandleKind"],["__moliWebGlHandleKind"]]}"#
    );
}

#[test]
fn html_canvas_2d_text_methods_are_available_for_fingerprinting_scripts() {
    let mut vm = new_storage_test_vm("https://canvas-2d-text-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  const ctx = canvas.getContext('2d');
  ctx.font = '16px Arial';
  ctx.fillText('Moli', 2, 3);
  ctx.strokeText('Moli', 2, 3);
  const metrics = ctx.measureText('Moli');
  return [
    typeof ctx.fillText,
    typeof ctx.strokeText,
    typeof ctx.clearRect,
    typeof ctx.measureText,
    metrics.width > 0,
    canvas.toDataURL().startsWith('data:image/png;base64,')
  ].join('|');
})()
"#,
        )
        .expect("canvas 2d text surface should evaluate");

    assert_eq!(result, "function|function|function|function|true|true");
}

#[test]
fn canvas_render_hints_survive_nested_saves_and_reject_invalid_keywords() {
    let mut vm = new_storage_html_test_vm("https://canvas-render-hints.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const c = canvas.getContext('2d');
              for (const [name, values] of [
                ['fontKerning', ['normal','none']],
                ['textRendering', ['optimizeSpeed','optimizeLegibility','geometricPrecision']]
              ]) {
                if (c[name] !== 'auto') return name;
                const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(c), name).set;
                let calls = 0;
                const arg = {toString() { calls++; return values[0]; }};
                try { setter.call({},arg); return 'receiver'; }
                catch (e) { if (!(e instanceof TypeError) || calls) return 'conversion order'; }
                c.save();
                c[name] = arg;
                c.save();
                for (const value of values) {
                  c[name] = value;
                  c[name] = value.toUpperCase();
                  c[name] = 'inherit';
                  if (c[name] !== value) return value;
                }
                c.restore();
                if (c[name] !== values[0] || calls !== 1) return 'restore';
                c.restore();
                if (c[name] !== 'auto') return 'outer';
                c[name] = values[1];
                canvas.width++;
                if (c[name] !== 'auto') return 'resize';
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
fn canvas_text_metrics_width_is_a_branded_readonly_snapshot() {
    let mut vm = new_storage_test_vm("https://text-metrics.test/");
    let result = vm
        .eval(
            r#"
            (() => {
              const contexts = [
                document.createElement('canvas').getContext('2d'),
                new OffscreenCanvas(1, 1).getContext('2d')
              ];
              const descriptor = Object.getOwnPropertyDescriptor(TextMetrics.prototype, 'width');
              const outcome = callback => {
                try { callback(); return 'ok'; } catch (error) { return error.name; }
              };
              return JSON.stringify({
                descriptor: [descriptor.get.name, descriptor.get.length,
                  descriptor.set === undefined, descriptor.enumerable, descriptor.configurable],
                constructor: outcome(() => new TextMetrics()),
                results: contexts.map(context => {
                  context.font = '10px Arial';
                  const metrics = context.measureText('Hello');
                  const width = metrics.width;
                  const ownNames = Object.getOwnPropertyNames(metrics);
                  metrics.width = -1;
                  metrics.__moliTextMetricsWidth = -2;
                  context.font = '20px Arial';
                  return [
                    metrics instanceof TextMetrics,
                    Object.prototype.toString.call(metrics),
                    ownNames.length, width > 0, metrics.width === width,
                    context.measureText('Hello').width > width,
                    context.measureText('').width,
                    outcome(() => { 'use strict'; metrics.width = 42; }),
                    outcome(() => descriptor.get.call(Object.create(metrics))),
                    outcome(() => context.measureText.call({}, 'Hello'))
                  ];
                }),
                fakeReceivers: [null, undefined, {}, TextMetrics.prototype,
                  { __moliTextMetricsWidth: 1 }].map(value => outcome(() => descriptor.get.call(value)))
              });
            })()
            "#,
        )
        .expect("TextMetrics width contract should evaluate");
    assert_eq!(
        result,
        r#"{"descriptor":["get width",0,true,true,true],"constructor":"TypeError","results":[[true,"[object TextMetrics]",0,true,true,true,0,"TypeError","TypeError","TypeError"],[true,"[object TextMetrics]",0,true,true,true,0,"TypeError","TypeError","TypeError"]],"fakeReceivers":["TypeError","TypeError","TypeError","TypeError","TypeError"]}"#
    );
}

#[test]
fn canvas_text_metrics_uses_the_context_realm() {
    let mut vm = new_storage_test_vm("https://text-metrics-realm.test/");
    let result = vm
        .eval(
            r#"
            (() => {
              const frame = document.createElement('iframe');
              document.appendChild(document.createElement('html')).appendChild(frame);
              const child = frame.contentWindow;
              const localContext = document.createElement('canvas').getContext('2d');
              const childContext = child.document.createElement('canvas').getContext('2d');
              const local = childContext.measureText.call(localContext, 'Hello');
              const foreign = localContext.measureText.call(childContext, 'Hello');
              const getter = Object.getOwnPropertyDescriptor(TextMetrics.prototype, 'width').get;
              const childGetter = Object.getOwnPropertyDescriptor(child.TextMetrics.prototype, 'width').get;
              const width = foreign.width;
              const vertical = ['actualBoundingBoxAscent', 'actualBoundingBoxDescent'].map(name => [
                Object.getOwnPropertyDescriptor(TextMetrics.prototype, name).get, foreign[name]
              ]);
              const checks = [
                Object.getPrototypeOf(local) === TextMetrics.prototype,
                Object.getPrototypeOf(foreign) === child.TextMetrics.prototype,
                getter.call(foreign) === width, width > 0,
                Reflect.get(child.TextMetrics.prototype, 'width', local) === local.width
              ];
              try {
                childGetter.call(Object.create(child.TextMetrics.prototype));
                return 'accepted forged receiver';
              } catch (error) {
                checks.push(error instanceof child.TypeError && !(error instanceof TypeError));
              }
              child.TextMetrics = function () { throw Error('author constructor'); };
              checks.push(childContext.measureText('Hello').width === width);
              Object.setPrototypeOf(foreign, null);
              frame.remove();
              checks.push(getter.call(foreign) === width, childGetter.call(foreign) === width);
              for (const [read, value] of vertical) {
                checks.push(Number.isFinite(value), read.call(foreign) === value);
              }
              return checks.every(Boolean) ? 'ok' : checks.join('|');
            })()
            "#,
        )
        .expect("TextMetrics should use the canvas context's realm");
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn canvas_text_metrics_keep_the_isolated_world_realm() {
    let mut vm = new_parsed_test_vm(
        "https://text-metrics-isolated.test/",
        "<!doctype html><html><body></body></html>",
    );
    vm.eval(
        r#"
        globalThis.frame = document.body.appendChild(document.createElement("iframe"));
        frame.contentDocument.body.innerHTML = "<canvas id='shared-canvas'></canvas>";
    "#,
    )
    .expect("child canvas should initialize");
    let child_context_id =
        materialize_single_child_default_realm_for_test(&mut vm, "isolated canvas setup");
    let frame_id = vm
        .child_default_frame_id_for_execution_context_id(child_context_id)
        .expect("child frame id should exist");
    let isolated_context_id = vm
        .create_isolated_world_for_frame(&frame_id, "canvas-utility", false)
        .expect("isolated world should initialize");
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated_context_id,
            r#"
            (() => {
              TextMetrics.prototype.isolatedMarker = true;
              const canvases = [
                document.getElementById("shared-canvas"),
                document.createElement("canvas"),
                new OffscreenCanvas(10, 10),
              ];
              return canvases.every(canvas => {
                const metrics = canvas.getContext("2d").measureText("Hello");
                return Object.getPrototypeOf(metrics) === TextMetrics.prototype &&
                    metrics.isolatedMarker === true && metrics.width > 0;
              });
            })()
            "#,
        )
        .expect("TextMetrics should keep the canvas wrapper's isolated realm"),
        "true"
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const child = frame.contentWindow;
              const canvas = child.document.getElementById("shared-canvas");
              const metrics = canvas.getContext("2d").measureText("Hello");
              return Object.getPrototypeOf(metrics) === child.TextMetrics.prototype &&
                  metrics.isolatedMarker === undefined && metrics.width > 0;
            })()
            "#,
        )
        .expect("default-world TextMetrics should keep separate prototypes"),
        "true"
    );
}

#[test]
fn canvas_pattern_snapshots_pixels_and_applies_live_transforms_to_fills_and_strokes() {
    let mut vm = new_storage_test_vm("https://canvas-pattern.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const tile = new OffscreenCanvas(2, 1);
  const ctx = tile.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  ctx.fillStyle = 'blue';
  ctx.fillRect(1, 0, 1, 1);
  const pattern = ctx.createPattern(tile, 'repeat');
  ctx.clearRect(0, 0, 2, 1);
  const canvas = document.createElement('canvas');
  canvas.width = 8;
  canvas.height = 4;
  const dest = canvas.getContext('2d');
  dest.fillStyle = pattern;
  dest.strokeStyle = pattern;
  const read = y => {
    const data = dest.getImageData(0, y, 8, 1).data;
    let row = '';
    for (let i = 0; i < data.length; i += 4) {
      row += !data[i+3] ? '.' : data[i] ? 'R' : data[i+2] ? 'B' : '?';
    }
    return row;
  };
  dest.fillRect(1, 0, 3, 1);
  dest.fillRect(4, 0, 4, 1);
  pattern.setTransform({e: 1});
  dest.fillRect(0, 1, 8, 1);
  dest.translate(1, 0);
  dest.beginPath();
  dest.rect(0, 2, 7, 1);
  dest.fill();
  dest.globalAlpha = 0.5;
  dest.strokeRect(-2, 3.5, 10, 4);
  const result = [pattern instanceof CanvasPattern, dest.fillStyle === pattern,
    dest.strokeStyle === pattern, read(0), read(1), read(2), read(3),
    dest.getImageData(3, 3, 1, 1).data[3]];
  dest.fillStyle = 'red';
  result.push(dest.fillStyle);
  canvas.width = 1;
  result.push(dest.strokeStyle);
  return JSON.stringify(result);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r##"[true,true,true,".BRBRBRB","BRBRBRBR",".BRBRBRB","RBRBRBRB",128,"#ff0000","#000000"]"##
    );
}

#[test]
fn canvas_pattern_direct_rect_matches_path_coverage_and_compositing() {
    let mut vm = new_storage_test_vm("https://canvas-pattern-rect.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const tile = new OffscreenCanvas(3, 2);
  const tc = tile.getContext('2d');
  tc.fillStyle = 'red';
  tc.fillRect(0, 0, 2, 1);
  tc.fillStyle = 'rgba(0, 0, 255, 0.5)';
  tc.fillRect(1, 1, 2, 1);
  const html = document.createElement('canvas');
  html.width = 13;
  html.height = 9;
  for (const canvas of [html, new OffscreenCanvas(13, 9)]) {
    const ctx = canvas.getContext('2d');
    ctx.imageSmoothingEnabled = false;
    const rects = [[10, 4, -14, -5], [2, 1, 7, 5], [20, 20, 1, 1]];
    const render = (pattern, op, rect, path) => {
      ctx.resetTransform();
      ctx.globalAlpha = 1;
      ctx.globalCompositeOperation = 'source-over';
      ctx.fillStyle = 'lime';
      ctx.fillRect(0, 0, 13, 9);
      ctx.translate(1, 1);
      ctx.globalAlpha = 0.5;
      ctx.globalCompositeOperation = op;
      ctx.fillStyle = pattern;
      if (path) {
        ctx.beginPath();
        ctx.rect(...rect);
        ctx.fill();
      } else {
        ctx.fillRect(...rect);
      }
      return ctx.getImageData(0, 0, 13, 9).data;
    };
    for (const mode of ['repeat', 'repeat-x', 'repeat-y', 'no-repeat']) {
      const pattern = ctx.createPattern(tile, mode);
      for (const matrix of [{e: 3, f: 1}, {a: 0, b: -1, c: 1, d: 0, e: 2, f: 3}]) {
        pattern.setTransform(matrix);
        for (const op of ['source-over', 'copy', 'destination-in']) {
          for (const rect of rects) {
            const direct = render(pattern, op, rect, false);
            const path = render(pattern, op, rect, true);
            const i = direct.findIndex((value, i) => value !== path[i]);
            if (i !== -1) return JSON.stringify([mode, matrix, op, rect, i, direct[i], path[i]]);
          }
        }
      }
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
fn canvas_pattern_style_keeps_its_wrapper_alive_only_while_assigned() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-pattern-gc.test/");
    let collect = |vm: &mut crate::runtime::PageVmTaskExecutorTestHarness| {
        vm.renderer_document_isolate
            .clone()
            .with_entered_renderer_document_isolate(|isolate| {
                isolate.clear_kept_objects();
                isolate.low_memory_notification();
                Ok(())
            })
            .unwrap();
    };
    vm.eval(
        r#"
        globalThis.ctx = new OffscreenCanvas(2, 1).getContext("2d");
        (() => {
          const pattern = ctx.createPattern(ctx.canvas, 'repeat');
          pattern.context = ctx;
          globalThis.weakPattern = new WeakRef(pattern);
          ctx.fillStyle = ctx.strokeStyle = pattern;
          ctx.fillStyle = 'red';
          ctx.strokeStyle = 'not-a-color';
        })()
    "#,
    )
    .unwrap();
    collect(&mut vm);
    assert_eq!(
        vm.eval("weakPattern.deref() === ctx.strokeStyle && ctx.strokeStyle.context === ctx")
            .unwrap(),
        "true"
    );
    vm.eval("ctx.strokeStyle = 'blue'").unwrap();
    collect(&mut vm);
    assert_eq!(
        vm.eval("weakPattern.deref() === undefined").unwrap(),
        "true"
    );
}

#[test]
fn canvas_pattern_text_skips_empty_destination_surfaces() {
    let mut vm = new_storage_test_vm("https://canvas-empty-pattern-text.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const tile = new OffscreenCanvas(1, 1);
  tile.getContext('2d').fillRect(0, 0, 1, 1);
  for (const [w, h] of [[0, 12], [12, 0]]) {
    const html = document.createElement('canvas');
    html.width = w;
    html.height = h;
    for (const canvas of [html, new OffscreenCanvas(w, h)]) {
      const ctx = canvas.getContext('2d');
      ctx.fillStyle = ctx.strokeStyle = ctx.createPattern(tile, 'repeat');
      ctx.fillText('F', 0, 8);
      ctx.strokeText('F', 0, 8);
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
fn canvas_pattern_text_transforms_glyphs_and_samples_with_global_alpha() {
    let mut vm = new_storage_test_vm("https://canvas-pattern-text.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const tile = new OffscreenCanvas(2, 1);
  const tc = tile.getContext('2d');
  tc.fillStyle = 'red';
  tc.fillRect(0, 0, 1, 1);
  tc.fillStyle = 'blue';
  tc.fillRect(1, 0, 1, 1);
  const html = document.createElement('canvas');
  html.width = 48;
  html.height = 24;
  for (const canvas of [html, new OffscreenCanvas(48, 24)]) {
    const ctx = canvas.getContext('2d');
    ctx.font = '8px monospace';
    ctx.textBaseline = 'top';
    const pattern = ctx.createPattern(tile, 'repeat');
    ctx.fillStyle = ctx.strokeStyle = pattern;
    pattern.setTransform({e: 1});
    for (const method of ['fillText', 'strokeText']) {
      ctx.resetTransform();
      ctx.clearRect(0, 0, 48, 24);
      ctx.globalAlpha = 1;
      ctx[method]('F', 0, 0);
      const original = ctx.getImageData(0, 0, 8, 8).data;
      if (!original.some((v,i) => i%4 === 3 && v === 255)) return 'blank reference';
      // At 2x scale the sample is a quarter texel from the nearest center.
      for (const smooth of [false, true]) {
        ctx.imageSmoothingEnabled = smooth;
        ctx.resetTransform();
        ctx.clearRect(0, 0, 48, 24);
        ctx.translate(13, 3);
        ctx.scale(2, 2);
        ctx.globalAlpha = 0.5;
        ctx[method]('F', 0, 0);
        const moved = ctx.getImageData(0, 0, 48, 24).data;
        for (let y = 0; y < 24; ++y) {
          for (let x = 0; x < 48; ++x) {
            const u = Math.floor((x - 13)/2), v = Math.floor((y - 3)/2);
            const ink = u >= 0 && u < 8 && v >= 0 && v < 8 && original[4*(v*8+u)+3];
            const i = 4*(y*48+x);
            if (moved[i+3] !== (ink ? 128 : 0)) return [method, 'alpha', x, y, moved[i+3]].join();
            if (ink && (moved[i+(u%2 ? 0 : 2)] !== (smooth ? 191 : 255) ||
                        moved[i+(u%2 ? 2 : 0)] !== (smooth ? 64 : 0))) {
              return [method, 'tile', smooth, x, y].join();
            }
          }
        }
      }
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
fn canvas_pattern_validates_source_after_repetition_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-pattern-validates-source-after-repetition.test/",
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
                    const source = new OffscreenCanvas(1, 1);
                    let reads = 0;
                    const repetition = {toString() { reads++; source.width = 0; return "repeat"; }};
                    check(caught(() => ctx.createPattern({}, repetition)) instanceof TypeError, "source type");
                    check(reads === 0, "conversion skipped");
                    const error = caught(() => ctx.createPattern(source, repetition));
                    check(reads === 1 && error?.name === "InvalidStateError", "resized during conversion");
                    check(caught(() => ctx.createPattern(source, "bad"))?.name === "InvalidStateError",
                          "size precedes repetition syntax");
                    source.width = 1;
                    check(ctx.createPattern(source, "repeat") instanceof CanvasPattern, "usable again");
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
fn canvas_pattern_repeats_on_each_axis_and_validates_sources() {
    let mut vm = new_storage_test_vm("https://canvas-pattern.test/");
    let result = vm.eval(r#"
(() => {
  const tile = document.createElement('canvas');
  tile.width = tile.height = 1;
  tile.getContext('2d').fillRect(0, 0, 1, 1);
  const dst = new OffscreenCanvas(2, 2).getContext('2d');
  const results = ['', null, 'repeat', 'repeat-x', 'repeat-y', 'no-repeat'].map(mode => {
    dst.clearRect(0, 0, 2, 2);
    dst.fillStyle = dst.createPattern(tile, mode);
    dst.fillRect(0, 0, 2, 2);
    return [...dst.getImageData(0, 0, 2, 2).data].filter((v,i) => i % 4 === 3).map(Number).join(',');
  });
  const error = fn => { try { fn(); } catch (e) { return e.name; } };
  results.push(error(() => dst.createPattern(tile, 'REPEAT')),
    error(() => dst.createPattern(tile, undefined)),
    error(() => dst.createPattern(tile)),
    error(() => dst.createPattern({}, 'repeat')),
    error(() => dst.createPattern(new OffscreenCanvas(0, 1), 'repeat')));
  return JSON.stringify(results);
})()
"#).unwrap();
    assert_eq!(
        result,
        r##"["255,255,255,255","255,255,255,255","255,255,255,255","255,255,0,0","255,0,255,0","255,0,0,0","SyntaxError","SyntaxError","TypeError","TypeError","InvalidStateError"]"##
    );
}

#[test]
fn html_canvas_linear_gradient_surface_is_available_for_fingerprinting_scripts() {
    let mut vm = new_storage_test_vm("https://canvas-linear-gradient-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const gradient = ctx.createLinearGradient(0, 0, 10, 10);
  const probe = fn => {
    try {
      fn();
      return 'ok';
    } catch (error) {
      return error.name;
    }
  };
  const addStops = probe(() => {
    gradient.addColorStop(0, '#fff');
    gradient.addColorStop(1, 'rgba(0, 0, 0, 0.5)');
  });
  const badOffset = probe(() => gradient.addColorStop(2, '#fff'));
  const badCoordinate = probe(() => ctx.createLinearGradient(0, 0, Infinity, 10));
  return JSON.stringify({
    createType: typeof ctx.createLinearGradient,
    addType: typeof gradient.addColorStop,
    instance: gradient instanceof CanvasGradient,
    tag: Object.prototype.toString.call(gradient),
    addStops,
    badOffset,
    badCoordinate
  });
})()
"#,
        )
        .expect("canvas linear gradient surface should evaluate");

    assert_eq!(
        result,
        r##"{"createType":"function","addType":"function","instance":true,"tag":"[object CanvasGradient]","addStops":"ok","badOffset":"IndexSizeError","badCoordinate":"TypeError"}"##
    );
}

// CreepJS paints its canvas fingerprint with radial gradients; without the
// method its whole canvas 2d section fails.
#[test]
fn html_canvas_radial_gradient_matches_chromium_argument_handling() {
    let mut vm = new_storage_test_vm("https://canvas-radial-gradient-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const probe = fn => {
    try {
      fn();
      return 'ok';
    } catch (error) {
      return error.name;
    }
  };
  const gradient = ctx.createRadialGradient(5, 5, 0, 5, 5, 10);
  const addStops = probe(() => {
    gradient.addColorStop(0, 'red');
    gradient.addColorStop(1, 'blue');
  });
  return JSON.stringify({
    length: ctx.createRadialGradient.length,
    instance: gradient instanceof CanvasGradient,
    addStops,
    negativeRadius: probe(() => ctx.createRadialGradient(0, 0, -1, 0, 0, 1)),
    nonFinite: probe(() => ctx.createRadialGradient(0, 0, 0, NaN, 0, 1)),
    tooFewArguments: probe(() => ctx.createRadialGradient(0, 0, 0, 0, 0)),
    illegalInvocation: probe(() => ctx.createRadialGradient.call({}, 0, 0, 0, 0, 0, 1))
  });
})()
"#,
        )
        .expect("canvas radial gradient surface should evaluate");

    assert_eq!(
        result,
        r##"{"length":6,"instance":true,"addStops":"ok","negativeRadius":"IndexSizeError","nonFinite":"TypeError","tooFewArguments":"TypeError","illegalInvocation":"TypeError"}"##
    );
}

#[tokio::test(flavor = "current_thread")]
async fn canvas_png_export_preserves_color_space_and_sample_depth() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://canvas-png.test/", &loader);
    vm.eval(
        r#"
        globalThis.pngResult = 'pending';
        (async () => {
            for (const offscreen of [false, true]) {
                for (const wide of [false, true]) {
                    const canvas = offscreen ? new OffscreenCanvas(2, 1) : document.createElement('canvas');
                    canvas.width = 2;
                    canvas.height = 1;
                    const colorSpace = wide ? 'display-p3' : 'srgb-linear';
                    const colorType = wide ? 'unorm8' : 'float16';
                    const ctx = canvas.getContext('2d', {colorSpace, colorType});
                    if (wide) {
                        ctx.fillStyle = 'color(display-p3 1 0 0 / 0.5)';
                        ctx.fillRect(0, 0, 2, 1);
                    } else {
                        // These grays would collapse to the same 8-bit sample.
                        const p = new Float16Array([0.5, 0.5, 0.5, 1, 0.501, 0.501, 0.501, 1]);
                        ctx.putImageData(new ImageData(p, 2, 1, {colorSpace, pixelFormat:'rgba-float16'}), 0, 0);
                    }
                    const depth = wide ? 8 : 16;
                    if (!offscreen && atob(canvas.toDataURL().split(',')[1]).charCodeAt(24) !== depth)
                        throw Error('data URL bit depth ' + colorSpace);
                    const pending = offscreen ? canvas.convertToBlob() : new Promise(resolve => canvas.toBlob(resolve));
                    ctx.clearRect(0, 0, 2, 1);
                    const blob = await pending;
                    if (new Uint8Array(await blob.arrayBuffer())[24] !== depth) throw Error('Blob bit depth');
                    const bitmap = await createImageBitmap(blob);
                    ctx.drawImage(bitmap, 0, 0);
                    bitmap.close();
                    const out = ctx.getImageData(0, 0, 2, 1, {colorSpace, pixelFormat:'rgba-float16'}).data;
                    if (wide) {
                        if (Math.abs(out[0] - 1) > 0.01 || Math.abs(out[1]) > 0.01 ||
                            Math.abs(out[2]) > 0.01 || Math.abs(out[3] - 0.5) > 0.01)
                            throw Error('P3 or alpha lost: ' + out);
                    } else if (!(out[4] > out[0] && Math.abs(out[0] - 0.5) < 0.001)) {
                        throw Error('linear samples lost: ' + out);
                    }
                }
            }
            return 'ok';
        })().then(value => pngResult = value, error => pngResult = String(error));
        "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "pngResult !== 'pending'",
        "true",
        "Canvas PNG serialization and decoding should finish",
    )
    .await;
    assert_eq!(vm.eval("pngResult").unwrap(), "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn offscreen_canvas_convert_to_blob_snapshots_pixels_and_converts_options() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://offscreen-encoding.test/",
        &loader,
    );
    vm.eval(
        r#"
        globalThis.blobResult = 'pending';
        (async () => {
            const canvas = new OffscreenCanvas(2, 1);
            const ctx = canvas.getContext('2d');
            ctx.fillStyle = 'red';
            ctx.fillRect(0, 0, 2, 1);
            const order = [];
            const pending = canvas.convertToBlob({
                get type() { order.push('type'); return 'IMAGE/JPEG'; },
                get quality() { order.push('quality'); return 0.8; }
            });
            canvas.width = 3;
            const jpeg = await pending;
            if (order.join() !== 'quality,type') return 'order: ' + order;
            if (!(jpeg instanceof Blob) || jpeg.type !== 'image/jpeg' || !jpeg.size) return 'jpeg';
            const header = new Uint8Array(await jpeg.arrayBuffer());
            if (header[0] !== 255 || header[1] !== 216 || header[2] !== 255) return 'JPEG bytes';
            const pendingPng = canvas.convertToBlob({type: 'image/unsupported'});
            canvas.width = 4;
            const png = await pendingPng;
            if (png.type !== 'image/png' || !png.size) return 'png';
            const data = new DataView(await png.arrayBuffer());
            if (data.getUint32(0) !== 0x89504e47 || data.getUint32(16) !== 3 ||
                data.getUint32(20) !== 1) return 'PNG dimensions';
            canvas.height = 0;
            try {
                await canvas.convertToBlob();
                return 'empty canvas';
            } catch (error) {
                if (error.name !== 'IndexSizeError') return error.name;
            }
            return 'ok';
        })().then(value => blobResult = value, error => blobResult = String(error));
    "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "blobResult !== 'pending'",
        "true",
        "offscreen Blob reads should finish",
    )
    .await;
    assert_eq!(vm.eval("blobResult").unwrap(), "ok");
}

#[tokio::test(flavor = "current_thread")]
async fn canvas_to_blob_encodes_jpeg_and_keeps_png_fallback() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://canvas-blob-encoding.test/",
        &loader,
    );
    vm.eval(
        r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 2;
  canvas.getContext('2d').fillRect(0, 0, 2, 2);
  globalThis.blobEncoding = [];
  canvas.toBlob(async blob => {
    const bytes = new Uint8Array(await blob.arrayBuffer());
    blobEncoding[0] = [blob.type, ...bytes.slice(0, 3)];
  }, 'IMAGE/JPEG', 0.75);
  canvas.toBlob(async blob => {
    const bytes = new Uint8Array(await blob.arrayBuffer());
    blobEncoding[1] = [blob.type, ...bytes.slice(0, 4)];
  }, 'image/unsupported');
})()
"#,
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while vm
        .eval_without_microtask_checkpoint_for_test(
            "blobEncoding[0] !== undefined && blobEncoding[1] !== undefined",
        )
        .unwrap()
        != "true"
    {
        wait_for_one_selected_page_task_executor_test_turn_until(&mut vm, &loader, deadline)
            .await
            .expect("both canvas blob callbacks should complete");
    }
    assert_eq!(
        vm.eval_without_microtask_checkpoint_for_test("JSON.stringify(blobEncoding)")
            .unwrap(),
        r#"[["image/jpeg",255,216,255],["image/png",137,80,78,71]]"#
    );
}

#[test]
fn html_canvas_to_data_url_tracks_canvas_dimensions() {
    let mut vm = new_storage_test_vm("https://canvas-data-url-dimensions.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const base = document.createElement('canvas');
  const small = document.createElement('canvas');
  small.width = 17;
  small.height = 9;
  const large = document.createElement('canvas');
  large.width = 32;
  large.height = 18;
  return JSON.stringify({
    base: base.toDataURL(),
    small: small.toDataURL(),
    large: large.toDataURL(),
    jpeg: small.toDataURL({ toString() { return 'IMAGE/JPEG'; } }, {
      valueOf() { throw new Error('quality must not be converted'); }
    }),
    unsupported: small.toDataURL('image/gif'),
    empty: (() => {
      const zero = document.createElement('canvas');
      zero.width = 0;
      zero.height = 0;
      return zero.toDataURL();
    })()
  });
})()
"#,
        )
        .expect("canvas data urls should evaluate");

    let value: serde_json::Value =
        serde_json::from_str(&result).expect("canvas data urls should be valid json");
    let base = value["base"].as_str().expect("base data url");
    let small = value["small"].as_str().expect("small data url");
    let large = value["large"].as_str().expect("large data url");
    let empty = value["empty"].as_str().expect("empty data url");

    assert_eq!(decode_png_dimensions_from_data_url(base), (300, 150));
    assert_ne!(small, large);
    assert_eq!(decode_png_dimensions_from_data_url(small), (17, 9));
    assert_eq!(decode_png_dimensions_from_data_url(large), (32, 18));
    let jpeg = value["jpeg"]
        .as_str()
        .and_then(|url| url.strip_prefix("data:image/jpeg;base64,"))
        .expect("JPEG data URL");
    let jpeg = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, jpeg)
        .expect("JPEG data URL contains base64");
    let decoded = moli_image::decode_jpeg(&jpeg).expect("data URL contains JPEG pixels");
    assert_eq!((decoded.width, decoded.height), (17, 9));
    assert_eq!(value["unsupported"].as_str(), Some(small));
    assert_eq!(empty, "data:,");
}

#[test]
fn html_canvas_fill_rect_mutates_pixels_and_export() {
    let mut vm = new_storage_test_vm("https://canvas-fill-rect.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 4;
  const blank = canvas.toDataURL();
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(1, 1, 2, 1);
  const data = Array.from(ctx.getImageData(0, 0, 4, 4).data);
  const hit = data.slice((1 * 4 + 1) * 4, (1 * 4 + 1) * 4 + 4);
  const miss = data.slice(0, 4);
  return JSON.stringify({
    changed: blank !== canvas.toDataURL(),
    hit,
    miss
  });
})()
"#,
        )
        .expect("canvas fillRect should evaluate");

    assert_eq!(
        result,
        r#"{"changed":true,"hit":[255,0,0,255],"miss":[0,0,0,0]}"#
    );
}

#[test]
fn html_canvas_clear_rect_only_clears_target_region() {
    let mut vm = new_storage_test_vm("https://canvas-clear-rect.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 3;
  canvas.height = 2;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 3, 2);
  ctx.clearRect(1, 0, 1, 2);
  const data = Array.from(ctx.getImageData(0, 0, 3, 2).data);
  return JSON.stringify({
    left: data.slice(0, 4),
    clearedTop: data.slice(4, 8),
    clearedBottom: data.slice(16, 20),
    right: data.slice(8, 12)
  });
})()
"#,
        )
        .expect("canvas clearRect should evaluate");

    assert_eq!(
        result,
        r#"{"left":[255,0,0,255],"clearedTop":[0,0,0,0],"clearedBottom":[0,0,0,0],"right":[255,0,0,255]}"#
    );
}

#[test]
fn canvas_fill_preserves_full_coverage_inside_anisotropically_scaled_arcs() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(100,50)]) {
  canvas.width = 100;
  canvas.height = 50;
  const ctx = canvas.getContext('2d');
  // Even the corners are inside the disk in user space (25² + 50² < 56²).
  const circle = new Path2D();
  circle.arc(25, 50, 56, 0, 2 * Math.PI);
  for (const explicit of [false, true]) {
    ctx.clearRect(0,0,100,50);
    ctx.scale(2, 0.5);
    if (explicit) {
      ctx.fill(circle);
      ctx.resetTransform();
    } else {
      ctx.beginPath();
      ctx.arc(25, 50, 56, 0, 2 * Math.PI);
      ctx.resetTransform();
      ctx.fill();
    }
    const pixels = ctx.getImageData(0,0,100,50).data;
    for (let i = 3; i < pixels.length; i += 4) {
      if (pixels[i] !== 255) throw Error([explicit, i >> 2, pixels[i]]);
    }
  }
  ctx.clearRect(0,0,100,50);
  ctx.fill(circle);
  if (ctx.getImageData(99,25,1,1).data[3]) throw Error('scaled the original Path2D');
  if (!ctx.isPointInPath(circle, 25, 10)) throw Error('changed hit testing');
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_curve_fills_and_clips_share_subpixel_edges() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const ctx = new OffscreenCanvas(48, 36).getContext('2d');
const path = new Path2D();
path.moveTo(2, 32);
path.quadraticCurveTo(6, 2, 23, 3.25);
path.bezierCurveTo(39, 3.25, 45, 16, 45, 32);
path.closePath();
path.rect(19, 20, 6, 6);
ctx.fill(path, 'evenodd');
const ink = ctx.getImageData(0, 0, 48, 36).data;
if (ink[(22 * 48 + 22) * 4 + 3] || ink[(16 * 48 + 22) * 4 + 3] !== 255)
  throw Error('wrong winding');
if (!ink.some((a,i) => i % 4 === 3 && a > 0 && a < 255)) throw Error('missing antialiasing');
ctx.clearRect(0,0,48,36);
ctx.clip(path, 'evenodd');
ctx.fillRect(0,0,48,36);
const clip = ctx.getImageData(0, 0, 48, 36).data;
for (let i = 3; i < ink.length; i += 4) {
  if (Math.abs(ink[i]-clip[i]) > 1) throw Error([i >> 2, ink[i], clip[i]]);
}
"###,
    )
    .unwrap();
}

#[test]
fn html_canvas_arc_fill_renders_pixels() {
    let mut vm = new_storage_test_vm("https://canvas-arc-fill.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 20;
  canvas.height = 20;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.beginPath();
  ctx.arc(10, 10, 5, 0, Math.PI * 2);
  ctx.fill();
  const data = Array.from(ctx.getImageData(0, 0, 20, 20).data);
  const center = data.slice((10 * 20 + 10) * 4, (10 * 20 + 10) * 4 + 4);
  const corner = data.slice(0, 4);
  return JSON.stringify({ center, corner });
})()
"#,
        )
        .expect("canvas arc fill should evaluate");

    assert_eq!(
        result, r#"{"center":[255,0,0,255],"corner":[0,0,0,0]}"#,
        "arc()+fill() must rasterize a filled disk"
    );
}

#[test]
fn html_canvas_line_stroke_renders_pixels() {
    let mut vm = new_storage_test_vm("https://canvas-line-stroke.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 20;
  canvas.height = 20;
  const ctx = canvas.getContext('2d');
  ctx.strokeStyle = 'green';
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(2, 10);
  ctx.lineTo(18, 10);
  ctx.stroke();
  const data = Array.from(ctx.getImageData(0, 0, 20, 20).data);
  const hit = data.slice((10 * 20 + 10) * 4, (10 * 20 + 10) * 4 + 4);
  const miss = data.slice(0, 4);
  return JSON.stringify({ hit, miss });
})()
"#,
        )
        .expect("canvas line stroke should evaluate");

    assert_eq!(
        result, r#"{"hit":[0,128,0,255],"miss":[0,0,0,0]}"#,
        "moveTo()+lineTo()+stroke() must rasterize the stroked line"
    );
}

#[test]
fn html_canvas_rect_path_fill_renders_pixels() {
    let mut vm = new_storage_test_vm("https://canvas-rect-path-fill.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 20;
  canvas.height = 20;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'blue';
  ctx.beginPath();
  ctx.rect(2, 2, 4, 3);
  ctx.fill();
  const data = Array.from(ctx.getImageData(0, 0, 20, 20).data);
  const inside = data.slice((3 * 20 + 3) * 4, (3 * 20 + 3) * 4 + 4);
  const outside = data.slice(0, 4);
  return JSON.stringify({ inside, outside });
})()
"#,
        )
        .expect("canvas rect path fill should evaluate");

    assert_eq!(
        result, r#"{"inside":[0,0,255,255],"outside":[0,0,0,0]}"#,
        "rect()+fill() must rasterize the rectangle"
    );
}

#[test]
fn image_data_preserves_linear_spaces_in_constructors_and_structured_clones() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            for (const colorSpace of ['srgb-linear', 'display-p3-linear']) {
                const opts = {colorSpace};
                const data = new Uint8ClampedArray([10, 20, 30, 128, 40, 50, 60, 255]);
                const populated = new ImageData(data, 1, 2, opts);
                const blank = new ImageData(2, 1, opts);
                const clone = structuredClone(populated);
                if (blank.colorSpace !== colorSpace || blank.data.some(v => v !== 0)) return 'blank';
                if (clone.colorSpace !== colorSpace || populated.colorSpace !== colorSpace ||
                    clone.data.join() !== data.join() || clone.width !== 1 || clone.height !== 2) return 'cloned';
                clone.data[0] = 77;
                if (data[0] !== 10 || populated.data !== data) return 'alias';
            }
            for (const colorSpace of ['SRGB-LINEAR', 'linear-srgb', 'display-p3-linear ']) {
                try { new ImageData(1,1,{colorSpace}); return 'accepted ' + colorSpace; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn html_canvas_path_fill_respects_translate() {
    let mut vm = new_storage_test_vm("https://canvas-path-translate.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 20;
  canvas.height = 20;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.translate(5, 5);
  ctx.beginPath();
  ctx.rect(0, 0, 3, 3);
  ctx.fill();
  const data = Array.from(ctx.getImageData(0, 0, 20, 20).data);
  const translated = data.slice((6 * 20 + 6) * 4, (6 * 20 + 6) * 4 + 4);
  const origin = data.slice(0, 4);
  return JSON.stringify({ translated, origin });
})()
"#,
        )
        .expect("canvas translated path fill should evaluate");

    assert_eq!(
        result, r#"{"translated":[255,0,0,255],"origin":[0,0,0,0]}"#,
        "translate() must move the path geometry"
    );
}

#[test]
fn html_canvas_stroke_respects_line_width() {
    let mut vm = new_storage_test_vm("https://canvas-stroke-line-width.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 20;
  canvas.height = 20;
  const ctx = canvas.getContext('2d');
  ctx.strokeStyle = 'lime';
  ctx.lineWidth = 6;
  ctx.beginPath();
  ctx.moveTo(2, 10);
  ctx.lineTo(18, 10);
  ctx.stroke();
  const data = Array.from(ctx.getImageData(0, 0, 20, 20).data);
  const center = data.slice((10 * 20 + 10) * 4, (10 * 20 + 10) * 4 + 4);
  const edge = data.slice((12 * 20 + 10) * 4, (12 * 20 + 10) * 4 + 4);
  return JSON.stringify({ center, edge });
})()
"#,
        )
        .expect("canvas stroke line width should evaluate");

    assert_eq!(
        result, r#"{"center":[0,255,0,255],"edge":[0,255,0,255]}"#,
        "a 6px stroke must cover y in [7, 12]"
    );
}

#[test]
fn canvas_context_rect_path_method_is_available_for_fingerprinting_scripts() {
    let mut vm = new_storage_test_vm("https://canvas-rect-path-method.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return error && error.name;
    }
  };
  const canvas = document.createElement('canvas');
  const html = canvas.getContext('2d');
  const offscreen = new OffscreenCanvas(2, 2).getContext('2d');
  const before = canvas.toDataURL();
  const htmlCall = probe(() => {
    html.rect(0, 0, 1, 1);
    html.beginPath();
    html.moveTo(0, 0);
    html.lineTo(1, 1);
    html.quadraticCurveTo(0, 1, 1, 1);
    html.bezierCurveTo(0, 0, 1, 1, 2, 2);
    html.arcTo(0, 0, 1, 1, 1);
    html.arc(1, 1, 1, 0, Math.PI, true);
    html.ellipse(1, 1, 1, 1, 0, 0, Math.PI, false);
    html.closePath();
    html.fill('evenodd');
    html.stroke();
    html.clip();
  });
  const offscreenCall = probe(() => {
    offscreen.rect("0", { valueOf() { return 0; } }, 1, 1);
    offscreen.beginPath();
    offscreen.arc(1, 1, 1, 0, Math.PI, true);
    offscreen.closePath();
    offscreen.fill();
  });
  return JSON.stringify({
    htmlType: typeof html.rect,
    offscreenType: typeof offscreen.rect,
    arcType: typeof html.arc,
    pointType: typeof html.isPointInPath,
    htmlCall,
    offscreenCall,
    pointInPath: html.isPointInPath(5, 5, 'evenodd'),
    pointInStroke: html.isPointInStroke(5, 5),
    changed: before !== canvas.toDataURL()
  });
})()
"#,
        )
        .expect("canvas rect path surface should evaluate");

    assert_eq!(
        result,
        r#"{"htmlType":"function","offscreenType":"function","arcType":"function","pointType":"function","htmlCall":"ok","offscreenCall":"ok","pointInPath":false,"pointInStroke":false,"changed":true}"#
    );
}

#[test]
fn html_canvas_fill_style_getter_canonicalizes_supported_values() {
    let mut vm = new_storage_test_vm("https://canvas-fill-style-canonicalization.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const values = [];
  ctx.fillStyle = 'rebeccapurple';
  values.push(ctx.fillStyle);
  ctx.fillStyle = '#abc';
  values.push(ctx.fillStyle);
  ctx.fillStyle = '#ff000080';
  values.push(ctx.fillStyle);
  return JSON.stringify(values);
})()
"#,
        )
        .expect("canvas fillStyle canonicalization should evaluate");

    assert_eq!(result, r##"["#663399","#aabbcc","rgba(255, 0, 0, 0.5)"]"##);
}

#[test]
fn canvas_context_constructors_preserve_declared_defaults() {
    let mut vm = new_storage_test_vm("https://canvas-context-defaults.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.createElement('canvas').getContext('2d');
  const offscreen = new OffscreenCanvas(2, 2).getContext('2d');
  const snapshot = ctx => ({
    fillStyle: ctx.fillStyle,
    font: ctx.font,
    imageSmoothingEnabled: ctx.imageSmoothingEnabled,
    imageSmoothingQuality: ctx.imageSmoothingQuality,
    globalAlpha: ctx.globalAlpha,
    globalCompositeOperation: ctx.globalCompositeOperation,
    ownPublic: [
      'fillStyle',
      'font',
      'imageSmoothingEnabled',
      'imageSmoothingQuality',
      'globalAlpha',
      'globalCompositeOperation'
    ].some(name => Object.prototype.hasOwnProperty.call(ctx, name))
  });
  return JSON.stringify({
    html: snapshot(html),
    offscreen: snapshot(offscreen),
    htmlInstance: html instanceof CanvasRenderingContext2D,
    offscreenInstance: offscreen instanceof OffscreenCanvasRenderingContext2D
  });
})()
"#,
        )
        .expect("canvas context default declarations should evaluate");

    assert_eq!(
        result,
        r##"{"html":{"fillStyle":"#000000","font":"10px sans-serif","imageSmoothingEnabled":true,"imageSmoothingQuality":"low","globalAlpha":1,"globalCompositeOperation":"source-over","ownPublic":false},"offscreen":{"fillStyle":"#000000","font":"10px sans-serif","imageSmoothingEnabled":true,"imageSmoothingQuality":"low","globalAlpha":1,"globalCompositeOperation":"source-over","ownPublic":false},"htmlInstance":true,"offscreenInstance":true}"##
    );
}

#[test]
fn canvas_line_dash_uses_webidl_sequence_conversion_and_private_state() {
    let mut vm = new_storage_test_vm("https://canvas-line-dash-sequence.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const ctx = document.createElement('canvas').getContext('2d');
  const initial = ctx.getLineDash();
  ctx.setLineDash([1, 2]);
  const array = ctx.getLineDash();

  function* generated() {
    yield 4;
    yield 5;
  }
  ctx.setLineDash(generated());
  const generator = ctx.getLineDash();

  let iteratorGets = 0;
  const overridden = [10, 11];
  Object.defineProperty(overridden, Symbol.iterator, {
    get() {
      iteratorGets += 1;
      return function* () {
        yield 6;
        yield 7;
      };
    }
  });
  ctx.setLineDash(overridden);
  const customIterator = ctx.getLineDash();

  ctx.setLineDash([3]);
  const odd = ctx.getLineDash();
  const copy = ctx.getLineDash();
  copy[0] = 99;
  ctx.setLineDash([-1, 2]);

  return JSON.stringify({
    initial,
    array,
    generator,
    customIterator,
    iteratorGets,
    odd,
    independentCopy: ctx.getLineDash(),
    ownVisibleState: Object.getOwnPropertyNames(ctx)
      .some(name => name === '__moliCanvasContextLineDash')
  });
})()
"#,
        )
        .expect("Canvas line dash sequence probe should evaluate");

    assert_eq!(
        result,
        r#"{"initial":[],"array":[1,2],"generator":[4,5],"customIterator":[6,7],"iteratorGets":1,"odd":[3,3],"independentCopy":[3,3],"ownVisibleState":false}"#
    );
}

#[test]
fn canvas_context_state_uses_private_slots_for_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://canvas-context-private-slots.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 1;
  const ctx = canvas.getContext('2d');
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith('__moliCanvasContext'))
    .sort()
    .join(',');
  const snapshot = () => [
    ctx.fillStyle,
    ctx.font,
    ctx.imageSmoothingEnabled,
    ctx.imageSmoothingQuality,
    ctx.globalAlpha,
    ctx.globalCompositeOperation
  ].join('|');

  const initialOwnSlots = internalNames(ctx);
  const defaults = snapshot();
  CanvasRenderingContext2D.prototype.__moliCanvasContextFillStyle = '#00ff00';
  CanvasRenderingContext2D.prototype.__moliCanvasContextFont = '1px Arial';
  CanvasRenderingContext2D.prototype.__moliCanvasContextImageSmoothingEnabled = true;
  CanvasRenderingContext2D.prototype.__moliCanvasContextImageSmoothingQuality = 'low';
  CanvasRenderingContext2D.prototype.__moliCanvasContextGlobalAlpha = 0;
  CanvasRenderingContext2D.prototype.__moliCanvasContextGlobalCompositeOperation = 'copy';

  ctx.fillStyle = '#ff0000';
  ctx.font = '20px Arial';
  ctx.imageSmoothingEnabled = false;
  ctx.imageSmoothingQuality = 'high';
  ctx.globalAlpha = 0.5;
  ctx.globalCompositeOperation = 'source-over';
  const beforeSpoof = snapshot();
  const ownSlotsAfterSetter = internalNames(ctx);
  ctx.fillRect(0, 0, 1, 1);
  const beforeSpoofPixel = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
  const widthBeforeSpoof = ctx.measureText('Hi').width;

  ctx.__moliCanvasContextFillStyle = '#0000ff';
  ctx.__moliCanvasContextFont = '1px Arial';
  ctx.__moliCanvasContextImageSmoothingEnabled = true;
  ctx.__moliCanvasContextImageSmoothingQuality = 'low';
  ctx.__moliCanvasContextGlobalAlpha = 0;
  ctx.__moliCanvasContextGlobalCompositeOperation = 'copy';

  const afterSpoof = snapshot();
  ctx.fillRect(1, 0, 1, 1);
  const afterSpoofPixel = Array.from(ctx.getImageData(1, 0, 1, 1).data).join(',');
  const widthSame = ctx.measureText('Hi').width === widthBeforeSpoof;
  const fillStyleGetter = Object.getOwnPropertyDescriptor(
    CanvasRenderingContext2D.prototype,
    'fillStyle'
  ).get;
  let fakeFillStyleError = null;
  try {
    fillStyleGetter.call({});
  } catch (error) {
    fakeFillStyleError = error.name;
  }

  return JSON.stringify({
    initialOwnSlots,
    defaults,
    beforeSpoof,
    ownSlotsAfterSetter,
    beforeSpoofPixel,
    afterSpoof,
    afterSpoofPixel,
    ownSlotsAfterSpoof: internalNames(ctx),
    widthSame,
    fakeFillStyleError,
    instance: ctx instanceof CanvasRenderingContext2D
  });
})()
"#,
        )
        .expect("canvas context state should resist reflection and spoofing");

    assert_eq!(
        result,
        r##"{"initialOwnSlots":"","defaults":"#000000|10px sans-serif|true|low|1|source-over","beforeSpoof":"#ff0000|20px Arial|false|high|0.5|source-over","ownSlotsAfterSetter":"","beforeSpoofPixel":"255,0,0,128","afterSpoof":"#ff0000|20px Arial|false|high|0.5|source-over","afterSpoofPixel":"255,0,0,128","ownSlotsAfterSpoof":"__moliCanvasContextFillStyle,__moliCanvasContextFont,__moliCanvasContextGlobalAlpha,__moliCanvasContextGlobalCompositeOperation,__moliCanvasContextImageSmoothingEnabled,__moliCanvasContextImageSmoothingQuality","widthSame":true,"fakeFillStyleError":"TypeError","instance":true}"##
    );
}

#[test]
fn canvas_owner_and_backing_store_use_private_slots_for_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://canvas-owner-backing-store-slots.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 1;
  const other = document.createElement('canvas');
  other.width = 2;
  other.height = 1;
  const ctx = canvas.getContext('2d');
  const otherCtx = other.getContext('2d');
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => (
      name === '__moliCanvasOwner' ||
      name === '__moliCanvasBackingStore'
    ))
    .sort()
    .join(',');

  const initialContextSlots = internalNames(ctx);
  const initialCanvasSlots = internalNames(canvas);
  const canvasDescriptor = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'canvas');

  CanvasRenderingContext2D.prototype.__moliCanvasOwner = other;
  HTMLCanvasElement.prototype.__moliCanvasBackingStore =
    new Uint8ClampedArray([1, 2, 3, 4]);
  ctx.fillStyle = '#ff0000';
  ctx.fillRect(0, 0, 1, 1);
  const afterPrototypeSpoof = [
    Array.from(ctx.getImageData(0, 0, 1, 1).data).join(','),
    Array.from(otherCtx.getImageData(0, 0, 1, 1).data).join(','),
    internalNames(ctx),
    internalNames(canvas)
  ].join('|');

  ctx.__moliCanvasOwner = other;
  canvas.__moliCanvasBackingStore =
    new Uint8ClampedArray([0, 0, 255, 255, 0, 0, 255, 255]);
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(1, 0, 1, 1);
  const afterOwnSpoof = [
    Array.from(ctx.getImageData(0, 0, 2, 1).data).join(','),
    Array.from(otherCtx.getImageData(0, 0, 2, 1).data).join(','),
    internalNames(ctx),
    internalNames(canvas)
  ].join('|');

  return JSON.stringify({
    initialContextSlots,
    initialCanvasSlots,
    canvasProperty: [
      ctx.canvas === canvas,
      canvasDescriptor.enumerable
    ].join(':'),
    afterPrototypeSpoof,
    afterOwnSpoof
  });
})()
"#,
        )
        .expect("canvas owner and backing store should resist reflection and spoofing");

    assert_eq!(
        result,
        r#"{"initialContextSlots":"","initialCanvasSlots":"","canvasProperty":"true:true","afterPrototypeSpoof":"255,0,0,255|0,0,0,0||","afterOwnSpoof":"255,0,0,255,0,255,0,255|0,0,0,0,0,0,0,0|__moliCanvasOwner|__moliCanvasBackingStore"}"#
    );
}

#[test]
fn canvas_context_string_setters_parse_webidl_domstring() {
    let mut vm = new_storage_test_vm("https://canvas-context-string-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return error && error.name;
    }
  };

  const ctx = document.createElement('canvas').getContext('2d');
  ctx.font = null;
  const fontNull = ctx.font;
  ctx.font = undefined;
  const fontUndefined = ctx.font;
  ctx.font = { toString() { return '16px serif'; } };
  const fontObject = ctx.font;
  const fontSymbol = probe(() => { ctx.font = Symbol('font'); });
  const fontAfterSymbol = ctx.font;
  const fontThrow = probe(() => {
    ctx.font = { toString() { throw new RangeError('font'); } };
  });
  const fontAfterThrow = ctx.font;

  ctx.fillStyle = { toString() { return 'red'; } };
  const fillObject = ctx.fillStyle;
  const fillSymbol = probe(() => { ctx.fillStyle = Symbol('fill'); });
  const fillAfterSymbol = ctx.fillStyle;
  const fillThrow = probe(() => {
    ctx.fillStyle = { toString() { throw new RangeError('fill'); } };
  });
  const fillAfterThrow = ctx.fillStyle;

  const offscreen = new OffscreenCanvas(1, 1).getContext('2d');
  offscreen.font = { toString() { return '20px sans-serif'; } };
  offscreen.fillStyle = { toString() { return '#00ff00'; } };

  return JSON.stringify({
    fontNull,
    fontUndefined,
    fontObject,
    fontSymbol,
    fontAfterSymbol,
    fontThrow,
    fontAfterThrow,
    fillObject,
    fillSymbol,
    fillAfterSymbol,
    fillThrow,
    fillAfterThrow,
    offscreenFont: offscreen.font,
    offscreenFill: offscreen.fillStyle
  });
})()
"#,
        )
        .expect("canvas context string setter WebIDL boundary should evaluate");

    assert_eq!(
        result,
        r##"{"fontNull":"10px sans-serif","fontUndefined":"10px sans-serif","fontObject":"16px serif","fontSymbol":"TypeError","fontAfterSymbol":"16px serif","fontThrow":"RangeError","fontAfterThrow":"16px serif","fillObject":"#ff0000","fillSymbol":"TypeError","fillAfterSymbol":"#ff0000","fillThrow":"RangeError","fillAfterThrow":"#ff0000","offscreenFont":"20px sans-serif","offscreenFill":"#00ff00"}"##
    );
}

#[test]
fn canvas_bitmap_text_honors_global_opacity_and_destination_out() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-compositing.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for(const canvas of [document.createElement('canvas'), new OffscreenCanvas(120,50)]) {
                canvas.width = 120;
                canvas.height = 50;
                const c = canvas.getContext("2d");
                c.font = '22px sans-serif';
                for (const op of ['fillText', 'strokeText']) {
                    const peak = alpha => {
                        c.clearRect(0, 0, 120, 50);
                        c.globalAlpha = alpha;
                        c[op]('MMM', 5, 28);
                        const bytes = c.getImageData(0, 0, 120, 50).data;
                        let peak = 0;
                        for (let i = 3; i < bytes.length; i += 4) peak = Math.max(peak,bytes[i]);
                        return peak;
                    };
                    const full = peak(1), half = peak(0.5), none = peak(0);
                    if (!full || Math.abs(full / 2 - half) > 2 || none !== 0) return op + ' alpha';
                    c.globalAlpha = 1;
                    c.fillStyle = 'blue';
                    c.fillRect(0, 0, canvas.width, canvas.height);
                    c.globalCompositeOperation = 'destination-out';
                    c[op]('MMM', 5, 28);
                    const pixels = c.getImageData(0, 0, canvas.width, canvas.height).data;
                    if (pixels[3] !== 255 || !pixels.some((v, i) => i % 4 === 3 && v < 255))
                        return op + ' destination-out';
                    c.globalCompositeOperation = 'copy';
                    c[op]('MMM', 5, 28);
                    const copy = c.getImageData(0, 0, canvas.width, canvas.height).data;
                    if (copy[3] !== 0 || !copy.some((v, i) => i % 4 === 3 && v))
                        return op + ' copy';
                    c.globalCompositeOperation = 'source-over';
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
fn canvas_font_parses_css_and_snapshots_the_style_source() {
    let mut vm = new_storage_html_test_vm("https://canvas-font.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 24)]) {
  const ctx = canvas.getContext('2d');
  const { get, set } = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'font');
  let conversions = 0;
  const value = { toString() { ++conversions; return 'small-caps italic 400 12pt/2 Unknown Font, SERIF'; } };
  try { set.call({}, value); throw Error('missing receiver check'); }
  catch (e) { if (!(e instanceof TypeError) || conversions) throw e; }
  set.call(ctx, value);
  const expected = 'italic small-caps 16px "Unknown Font", serif';
  if (conversions !== 1 || get.call(ctx) !== expected) throw Error(ctx.font);
  for (const invalid of [null, undefined, '', '12px', 'inherit', '10px default', '16px var(--a)',
                         'var(--x, 12px Arial)', '12px serif !important', '12px serif; color:red']) {
    ctx.font = invalid;
    if (ctx.font !== expected) throw Error(invalid + ' replaced font with ' + ctx.font);
  }
  ctx.save();
  ctx.font = '300 1.5em "serif", MONOSPACE';
  if (ctx.font !== '300 15px "serif", monospace') throw Error(ctx.font);
  ctx.restore();
  if (ctx.font !== expected) throw Error('restore ' + ctx.font);
  ctx.font = 'message-box';
  if (!/^[\d.]+px .+/.test(ctx.font)) throw Error('system font ' + ctx.font);
  ctx.reset();
  if (ctx.font !== '10px sans-serif') throw Error('reset ' + ctx.font);
}
const canvas = document.createElement('canvas');
const ctx = canvas.getContext('2d');
document.documentElement.style.fontSize = '18px';
ctx.font = { toString() {
  canvas.style.cssText = 'font-size: 30px; font-weight: bold';
  document.body.appendChild(canvas);
  return 'bolder calc(50% + 1px) serif';
} };
canvas.style.fontSize = '24px';
if (ctx.font !== '900 16px serif') throw Error('computed snapshot ' + ctx.font);
ctx.font = '1em serif';
if (ctx.font !== '24px serif') throw Error('connected ' + ctx.font);
canvas.remove();
ctx.font = '1rem serif';
if (ctx.font !== '18px serif') throw Error('root size ' + ctx.font);
ctx.font = '1em serif';
if (ctx.font !== '10px serif') throw Error('detached ' + ctx.font);
"#,
    )
    .unwrap();
}

#[test]
fn canvas_text_style_enums_track_font_and_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-styles.test/");
    vm.eval(
        r#"
const settings = [
  ['fontKerning', 'auto', 'none'],
  ['fontStretch', 'normal', 'ultra-expanded'],
  ['fontVariantCaps', 'normal', 'all-petite-caps'],
  ['textRendering', 'auto', 'optimizeLegibility'],
];
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 24)]) {
  const ctx = canvas.getContext('2d');
  function check(index) {
    for (const setting of settings) {
      const key = setting[0];
      if (ctx[key] !== setting[index]) throw Error(key + ' = ' + ctx[key]);
    }
  }
  check(1);
  ctx.save();
  for (const [key, , token] of settings) {
    const { get, set } = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), key);
    let conversions = 0;
    const value = { toString() { ++conversions; return token; } };
    try { set.call({}, value); throw Error('bad receiver ' + key); }
    catch (e) { if (!(e instanceof TypeError) || conversions) throw e; }
    set.call(ctx, value);
    if (conversions !== 1 || get.call(ctx) !== token) throw Error(key);
    for (const invalid of [token.toUpperCase(), ' ' + token, null, undefined]) ctx[key] = invalid;
    try { ctx[key] = { toString() { throw new RangeError(); } }; throw Error(key); }
    catch (e) { if (!(e instanceof RangeError)) throw e; }
  }
  ctx.font = 'invalid';
  check(2);
  ctx.save();
  ctx.font = 'small-caps italic bold semi-condensed 18px serif';
  if (ctx.fontStretch !== 'semi-condensed' || ctx.fontVariantCaps !== 'small-caps' ||
      ctx.font !== 'italic bold small-caps 18px serif') throw Error(ctx.font);
  ctx.fontVariantCaps = 'petite-caps';
  if (ctx.font !== 'italic bold 18px serif') throw Error(ctx.font);
  ctx.fontVariantCaps = 'small-caps';
  if (ctx.font !== 'italic bold small-caps 18px serif') throw Error(ctx.font);
  ctx.font = '20px serif';
  if (ctx.fontVariantCaps !== 'normal' || ctx.fontStretch !== 'normal' ||
      ctx.fontKerning !== 'none' || ctx.textRendering !== 'optimizeLegibility')
    throw Error('assigning a new font');
  ctx.restore();
  check(2);
  if (ctx.font !== '10px sans-serif') throw Error('restored ' + ctx.font);
  ctx.restore();
  check(1);
  ctx.font = 'small-caps condensed 30px serif';
  ctx.textRendering = 'geometricPrecision';
  ctx.fontKerning = 'normal';
  ctx.reset();
  check(1);
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_language_preserves_dom_strings_and_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-language.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 24)]) {
  const ctx = canvas.getContext('2d');
  const { get, set } = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'lang');
  if (get.call(ctx) !== 'inherit') throw Error('initial language');
  let conversions = 0;
  const value = { toString() { ++conversions; return 'tr-TR'; } };
  try { set.call({}, value); throw Error('bad receiver'); }
  catch (e) { if (!(e instanceof TypeError) || conversions) throw e; }
  ctx.lang = value;
  if (conversions !== 1 || ctx.lang !== 'tr-TR') throw Error('language conversion');
  ctx.save();
  for (const tag of ['', 'inherit', 'not-a-real-lang', '\ud800', null, undefined]) {
    ctx.lang = tag;
    if (get.call(ctx) !== String(tag)) throw Error('changed DOMString');
  }
  ctx.restore();
  try { ctx.lang = Symbol(); throw Error('symbol'); }
  catch (e) { if (!(e instanceof TypeError)) throw e; }
  if (ctx.lang !== 'tr-TR') throw Error('language after throw');
  ctx.reset();
  if (ctx.lang !== 'inherit') throw Error('reset');
  ctx.lang = 'en';
  canvas.width += 1;
  if (ctx.lang !== 'inherit') throw Error('resize');
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_font_metrics_follow_the_primary_face_and_selected_baseline() {
    use base64::Engine;
    let mut vm = new_storage_html_test_vm("https://canvas-metrics.test/");
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem.ttf"
    ));
    let font = base64::engine::general_purpose::STANDARD.encode(bytes);
    vm.eval(&format!(
        r#"
const bytes = Uint8Array.from(atob('{font}'), c => c.charCodeAt(0));
document.fonts.add(new FontFace('Boxes', bytes));
document.fonts.add(new FontFace('Spaces', bytes, {{unicodeRange:'U+0020'}}));
document.fonts.add(new FontFace('Letters', bytes, {{unicodeRange:'U+0041'}}));
"#
    ))
    .unwrap();
    vm.eval(
        r#"
const eq = (actual, expected) => {
  if (!(Math.abs(actual - expected) < .001)) throw Error(actual + ' expected ' + expected);
};
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(100, 50)]) {
  const ctx = canvas.getContext('2d');
  ctx.font = '40px Boxes';
  const original = ctx.measureText('');
  for (const [anchor, origin] of [
    ['alphabetic', 0], ['top', 32], ['middle', 12], ['bottom', -8],
    ['hanging', original.hangingBaseline], ['ideographic', original.ideographicBaseline]
  ]) {
    ctx.textBaseline = anchor;
    for (const text of ['', 'A', '\u754c']) {
      const m = ctx.measureText(text);
      eq(m.fontBoundingBoxAscent, 32 - origin);
      eq(m.fontBoundingBoxDescent, 8 + origin);
      eq(m.emHeightAscent, 32 - origin);
      eq(m.emHeightDescent, 8 + origin);
      eq(m.alphabeticBaseline, -origin);
      eq(m.hangingBaseline, original.hangingBaseline - origin);
      eq(m.ideographicBaseline, original.ideographicBaseline - origin);
      if (text === 'A') eq(m.actualBoundingBoxAscent, 32 - origin);
    }
  }
  ctx.textBaseline = 'alphabetic';
  ctx.font = '40px monospace';
  const fallback = ctx.measureText('F');
  ctx.font = '40px Spaces, monospace';
  eq(ctx.measureText('F').fontBoundingBoxAscent, 32);
  ctx.textBaseline = 'top';
  eq(ctx.measureText('F').actualBoundingBoxAscent, fallback.actualBoundingBoxAscent - 32);
  ctx.textBaseline = 'alphabetic';
  ctx.font = '40px Letters, monospace';
  const m = ctx.measureText('A');
  eq(m.width, 24);
  eq(m.fontBoundingBoxAscent, fallback.fontBoundingBoxAscent);
  ctx.font = '10px monospace';
  ctx.textBaseline = 'middle';
  eq(ctx.measureText('').emHeightAscent, 5);
  eq(ctx.measureText('').emHeightDescent, 5);
  eq(original.fontBoundingBoxAscent, 32);
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_filter_snapshots_relative_units_and_current_color() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"const canvas = document.body.appendChild(document.createElement('canvas'));
canvas.style.cssText = "font-size: 15px; color: red";
const ctx = canvas.getContext("2d");
ctx.filter = "drop-shadow(1em 0 currentColor)";
canvas.style.cssText = "font-size: 25px; color: blue";
ctx.fillRect(0,0,2,2);
const sample = x => ctx.getImageData(x, 0,1,1).data.join();
if (sample(15) !== '255,0,0,255' || sample(25) !== '0,0,0,0') throw Error([ctx.filter,sample(10),sample(15),sample(25)]);
ctx.filter = "drop-shadow(1em 0 currentColor)";
ctx.fillRect(0,0,2,2);
if (sample(25) !== '0,0,255,255') throw Error('recomputed shadow ' + sample(25));"###).unwrap();
}

#[test]
fn canvas_layers_validate_gaussian_blur_and_respect_each_axis() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(7, 7)]) {
  canvas.width = canvas.height = 7;
  const ctx = canvas.getContext('2d');
  for (const stdDeviation of [undefined, 'foo', [1,2,3], NaN, {}, [1, Infinity]]) {
    try { ctx.beginLayer({filter:{name:'gaussianBlur', stdDeviation}}); throw Error('accepted deviation'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  try { ctx.endLayer(); throw Error('invalid blur created a layer'); }
  catch(e) { if (e.name !== 'InvalidStateError') throw e; }
  for (const stdDeviation of [[1,0], [0,1], 1]) {
    ctx.clearRect(0,0,7,7);
    ctx.beginLayer({filter: [{name:'gaussianBlur', stdDeviation}]});
    ctx.fillStyle = '#ff0000';
    ctx.fillRect(3,3,1,1);
    ctx.endLayer();
    const pixels = ctx.getImageData(0,0,7,7).data;
    const alpha = (x,y) => pixels[4*(7*y+x)+3];
    if (alpha(3,3) === 0 || alpha(3,3) === 255 || pixels[4*(7*3+3)] !== 255 ||
        (alpha(2,3) > 0) !== (stdDeviation[0] !== 0) ||
        (alpha(3,2) > 0) !== (stdDeviation[1] !== 0))
      throw Error('wrong blur axis ' + stdDeviation);
  }
}
"###).unwrap();
}

#[test]
fn canvas_filter_component_transfer_maps_straight_rgba_before_premultiplying() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r##"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 1)]) {
  canvas.width = 2;
  canvas.height = 1;
  const ctx = canvas.getContext('2d');
  const check = (x, expected) => {
    const pixel = ctx.getImageData(x, 0, 1, 1).data;
    if (expected.some((value, i) => Math.abs(pixel[i] - value) > 2))
      throw Error('expected ' + expected + ', got ' + pixel);
  };
  const table = new Float32Array([1, 0]);
  const filter = {
    name: 'componentTransfer',
    funcR: {type: 'table', tableValues: table},
    funcG: {type: 'discrete', tableValues: [0, 0.25, 0.75, 1]},
    funcB: {type: 'gamma', exponent: 2},
    funcA: {type: 'linear', slope: 0.5}
  };
  ctx.filter = new CanvasFilter(filter);
  table.fill(0);
  ctx.fillStyle = '#40808080';
  ctx.fillRect(0, 0, 1, 1);
  check(0, [191, 191, 64, 64]);
  ctx.fillStyle = 'white';
  ctx.fillRect(1, 0, 1, 1);
  check(1, [0, 255, 255, 128]);

  ctx.reset();
  ctx.beginLayer({filter: [
    {name: 'componentTransfer', funcR: {type: 'table', tableValues: new Set(['0.5'])},
     funcG: {type: 'discrete', tableValues: []}, funcB: {type: 'identity'}},
    {name: 'componentTransfer', funcR: {type: 'linear', slope: 3, intercept: -0.75}}
  ]});
  ctx.fillStyle = '#0080ff';
  ctx.fillRect(0, 0, 1, 1);
  ctx.endLayer();
  check(0, [191, 128, 255, 255]);
  check(1, [0, 0, 0, 0]);
}
"##,
    )
    .unwrap();
}

#[test]
fn canvas_filter_component_transfer_converts_tables_before_opening_a_layer() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r#"
const ctx = new OffscreenCanvas(1, 1).getContext('2d');
const descriptor = tableValues => ({name: 'componentTransfer', funcB: {type: 'table', tableValues}});
for (const make of [obj => new CanvasFilter(obj), obj => ctx.beginLayer({filter: obj})]) {
  for (const bad of [false, 1, null, {}, [Infinity], [NaN]]) {
    try { make(descriptor(bad)); throw Error('accepted invalid table'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  const marker = {};
  const sequence = { *[Symbol.iterator]() { yield 1; throw marker; } };
  try { make(descriptor(sequence)); throw Error('ignored iterator error'); }
  catch (e) { if (e !== marker) throw e; }
}
try { ctx.endLayer(); throw Error('invalid filter opened a layer'); }
catch (e) { if (e.name !== 'InvalidStateError') throw e; }
"#,
    )
    .unwrap();
}

#[test]
fn canvas_filter_turbulence_is_seeded_repeatable_and_independent_of_source() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const canvas = new OffscreenCanvas(8, 6);
const ctx = canvas.getContext('2d');
const options = {name:'turbulence', seed:42, numOctaves:3, type:'fractalNoise',
                 baseFrequency:[0.18,0.31], stitchTiles:'stitch'};
function draw(filter, color) {
  ctx.clearRect(0,0,8,6);
  ctx.filter = filter;
  ctx.fillStyle = color;
  ctx.fillRect(0,0,8,6);
  return ctx.getImageData(0,0,8,6).data;
}
const filter = new CanvasFilter(options);
const first = draw(filter, 'red');
const other = draw(filter, 'blue');
if (new Set(first).size < 20 || String(first) !== String(other)) throw Error('unstable turbulence');
ctx.reset();
ctx.beginLayer({filter:options});
ctx.endLayer();
if (String(ctx.getImageData(0,0,8,6).data) !== String(first)) throw Error('layer noise');
options.seed++;
if (String(draw(new CanvasFilter(options), 'red')) === String(first)) throw Error('seed ignored');
options.type = 'turbulence';
const noise = draw(new CanvasFilter(options), 'red');
if (String(noise) === String(first) || new Set(noise).size < 10) throw Error('no turbulence');
"###,
    )
    .unwrap();
}

#[test]
fn canvas_filter_turbulence_validates_before_drawing_and_handles_zero_frequency() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
const ctx = new OffscreenCanvas(1,1).getContext('2d');
for (const opts of [{type:'invalid'}, {seed:NaN}, {stitchTiles:true}, {baseFrequency:[1,-1]}, {numOctaves:-1}]) {
  const descriptor = { name:'turbulence', ...opts };
  try { ctx.beginLayer({filter:descriptor}); throw Error('accepted bad turbulence'); }
  catch(e) { if (!(e instanceof TypeError)) throw e; }
}
try { ctx.endLayer(); throw Error('unexpected layer'); }
catch(e) { if (e.name !== 'InvalidStateError') throw e; }
for (const [type, value] of [['fractalNoise',128],['turbulence',0]]) {
  ctx.clearRect(0,0,1,1);
  ctx.filter = new CanvasFilter({name:'turbulence',type,baseFrequency:0});
  ctx.fillRect(0,0,1,1);
  const rgba = ctx.getImageData(0,0,1,1).data;
  if (rgba.some(v => Math.abs(v-value)>1)) throw Error('zero frequency ' + type + ' ' + rgba);
}
"###).unwrap();
}

#[test]
fn canvas_filter_convolution_flips_the_kernel_and_respects_edge_modes() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(3,1)]) {
  canvas.width = 3; canvas.height = 1;
  const ctx = canvas.getContext('2d');
  for (const [mode, edge] of [['duplicate', '255,0,0,255'],['wrap','0,0,255,255'],['none','0,0,0,0']]) {
    ctx.clearRect(0,0,3,1);
    const kernel = [[0,0,1]];
    ctx.beginLayer({filter:{name:'convolveMatrix', kernelMatrix:kernel, edgeMode:mode}});
    kernel[0].fill(0);
    for (const [x,color] of ['red','#00ff00','blue'].entries()) {
      ctx.fillStyle = color;
      ctx.fillRect(x,0,1,1);
    }
    ctx.endLayer();
    const row = ctx.getImageData(0,0,3,1).data;
    if (String(row) !== edge + ',255,0,0,255,0,255,0,255') throw Error(mode + ': ' + row);
  }
  ctx.reset();
  ctx.filter = new CanvasFilter({name:'convolveMatrix', kernelMatrix:[[1],[1]], targetY:0,
                                 divisor:2, bias:0.25, preserveAlpha:true, edgeMode:'none'});
  ctx.fillStyle = 'rgba(255,0,0,0.5)';
  ctx.fillRect(0,0,1,1);
  const a = ctx.getImageData(0,0,1,1).data;
  for (const [i,expected] of [191,64,64,128].entries())
    if (Math.abs(a[i]-expected)>2) throw Error('preserve alpha ' + a);
}
"###).unwrap();
}

#[test]
fn canvas_filter_convolution_rejects_ragged_input_and_can_filter_alpha() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const ctx = new OffscreenCanvas(1,1).getContext('2d');
for (const kernelMatrix of [undefined, [], [[],[]], [[1],[1,2]], [[NaN]], [1,2]]) {
  for (const make of [obj => new CanvasFilter(obj), obj => ctx.beginLayer({filter:obj})]) {
    try { make({name:'convolveMatrix',kernelMatrix}); throw Error('bad kernel accepted'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
}
try { ctx.endLayer(); throw Error('bad matrix opened layer'); }
catch(e) { if (e.name !== 'InvalidStateError') throw e; }
ctx.filter = new CanvasFilter({name:'convolveMatrix',kernelMatrix:[[1]],divisor:2});
ctx.fillStyle = 'blue';
ctx.fillRect(0,0,1,1);
const pixel = ctx.getImageData(0,0,1,1).data;
if (pixel[2] !== 255 || Math.abs(pixel[3]-128)>1) throw Error('filtered alpha ' + pixel);
"###,
    )
    .unwrap();
}

#[test]
fn canvas_filter_drop_shadow_uses_group_alpha_and_destination_colors() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const descriptor = { name:'dropShadow', dx:2, dy:0, stdDeviation:[0,0],
                     floodColor:'#00ff0080', floodOpacity:0.5 };
const shared = new CanvasFilter(descriptor);
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(6,5)]) {
  canvas.width = 6; canvas.height = 5;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.filter = shared;
  ctx.fillRect(0,0,1,1);
  ctx.filter = 'none';
  ctx.beginLayer({filter: [descriptor]});
  ctx.fillRect(0,2,1,1);
  ctx.fillRect(0,2,1,1);
  ctx.endLayer();
  for (const y of [0,2]) {
    const row = ctx.getImageData(0,y,3,1).data;
    if (String(row) !== '255,0,0,255,0,0,0,0,0,255,0,64')
      throw Error('projected alpha ' + row);
  }
  ctx.beginLayer({filter: {name:'dropShadow', dx:2, dy:0, stdDeviation:[0,1]}});
  ctx.fillRect(0, 3, 1, 1);
  ctx.endLayer();
  const edge = ctx.getImageData(1,4,2,1).data;
  if (edge[3] || !edge[7]) throw Error('blurred in the wrong direction ' + edge);
}
descriptor.dx = 0;
const wide = new OffscreenCanvas(3,1).getContext('2d',{colorSpace:'display-p3'});
wide.filter = shared;
wide.fillRect(0,0,1,1);
const p = wide.getImageData(2,0,1,1,{colorSpace:'display-p3'}).data;
if (p[0] < 100 || p[1] < 230 || p[2] < 50 || p[3] !== 64)
  throw Error('sRGB shadow was not converted to display-p3 ' + p);
"###,
    )
    .unwrap();
}

#[test]
fn canvas_filter_drop_shadow_validates_members_before_mutating_the_context() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
const ctx = new OffscreenCanvas(4,4).getContext('2d');
const sentinel = {};
const base = { name: 'dropShadow', dx: 0 };
for (const options of [{dy:undefined}, {floodOpacity:NaN}, {floodColor:'invalid'}, {stdDeviation:[0,Infinity]}]) {
  const descriptor = Object.assign(Object.create(base), options);
  for (const invoke of [() => new CanvasFilter(descriptor), () => ctx.beginLayer({filter:descriptor})]) {
    try { invoke(); throw Error('accepted invalid dropShadow'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
}
try {
  ctx.beginLayer({filter: {name:'dropShadow', get dx(){throw sentinel;}}});
  throw Error('swallowed getter error');
} catch (e) { if (e !== sentinel) throw e; }
try { ctx.endLayer(); throw Error('unexpected layer'); }
catch(e) { if (e.name !== 'InvalidStateError') throw e; }
let reads = 0;
ctx.filter = new CanvasFilter({name:'dropShadow',get dx() { reads++; return 1; },dy:0,stdDeviation:0});
ctx.fillRect(0,0,1,1);
const p = ctx.getImageData(1,0,1,1).data;
if (reads !== 1 || String(p) !== '0,0,0,255') throw Error('default color ' + p);
"###).unwrap();
}

#[test]
fn canvas_filter_objects_preserve_identity_across_contexts_and_save_restore() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
if (CanvasFilter.length !== 1) throw Error('constructor arity');
for (const invoke of [() => CanvasFilter('none'), () => new CanvasFilter()]) {
  try { invoke(); throw Error('missing argument or new'); }
  catch(e) { if (!(e instanceof TypeError)) throw e; }
}
const canvas = document.createElement('canvas');
canvas.width = 3; canvas.height = 1;
const first = canvas.getContext('2d');
const other = new OffscreenCanvas(3, 1).getContext('2d');
class DerivedFilter extends CanvasFilter {}
const invert = new DerivedFilter('invert(100%)');
if (!(invert instanceof DerivedFilter) || Object.prototype.toString.call(invert) !== '[object CanvasFilter]')
  throw Error('prototype');
invert.toString = () => { throw Error('filter should not be stringified'); };
first.filter = invert;
first.save();
first.filter = 'blur(3px)';
first.restore();
if (first.filter !== invert) throw Error('saved filter');
other.filter = first.filter;
first.filter = 'not-a-filter';
if (first.filter !== invert || other.filter !== invert) throw Error('lost identity');
for (const ctx of [first, other]) {
  ctx.fillStyle = 'red';
  ctx.beginLayer();
  if (ctx.filter !== 'none') throw Error('inherited group effect');
  ctx.fillRect(0,0,1,1);
  ctx.endLayer();
  if (ctx.filter !== invert) throw Error('group restore');
  ctx.fillRect(1,0,1,1);
  if (String(ctx.getImageData(0,0,2,1).data) !== '0,255,255,255,0,255,255,255')
    throw Error('filter pixels');
  ctx.filter = 'none';
  ctx.fillRect(2,0,1,1);
  if (String(ctx.getImageData(2,0,1,1).data) !== '255,0,0,255') throw Error('stale filter');
  ctx.filter = invert;
  ctx.reset();
  if (ctx.filter !== 'none') throw Error('filter reset');
}
"###).unwrap();
}

#[test]
fn canvas_filter_objects_snapshot_effects_and_propagate_iterator_errors() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const m = [0,0,1,0,0, 0,1,0,0,0, 1,0,0,0,0, 0,0,0,1,0];
let reads = 0;
const filter = new CanvasFilter([
  {name:'colorMatrix', get values() { ++reads; return m; }},
  {name:'gaussianBlur', stdDeviation:[0,0]}
]);
m.fill(0);
const ctx = new OffscreenCanvas(1, 1).getContext('2d');
ctx.filter = filter;
ctx.fillStyle = 'red';
ctx.fillRect(0,0,1,1);
if (reads !== 1 || String(ctx.getImageData(0,0,1,1).data) !== '0,0,255,255')
  throw Error('filter did not snapshot inputs');
const sentinel = {};
try {
  ctx.filter = new CanvasFilter({get name() { throw sentinel; }});
  throw Error('no exception');
} catch (error) { if (error !== sentinel) throw error; }
if (ctx.filter !== filter) throw Error('conversion changed current filter');
const noop = new CanvasFilter([]);
ctx.filter = noop;
if (ctx.filter !== noop) throw Error('empty filter identity');
ctx.fillRect(0,0,1,1);
if (String(ctx.getImageData(0,0,1,1).data) !== '255,0,0,255') throw Error('empty filter pixels');
ctx.filter = {toString() { return 'invert(50%)'; }};
if (ctx.filter !== 'invert(50%)') throw Error('ordinary CSS string conversion');
"###,
    )
    .unwrap();
}

#[test]
fn canvas_layer_color_matrices_transform_straight_rgba_in_sequence() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 1)]) {
  canvas.width = 2; canvas.height = 1;
  const ctx = canvas.getContext('2d');
  const matrix = new Float32Array([
      0, 0, 0, 0, 0,
      1, 0, 0, 0, 0,
      0, 0, 0, 0, 0,
      0, 0, 0, 1, 0
  ]);
  let calls = 0;
  ctx.beginLayer({filter: {
    *[Symbol.iterator]() {
      ++calls;
      yield {name:'colorMatrix', values: matrix};
      yield {name:'colorMatrix', type:'saturate', values:1};
    }
  }});
  matrix.fill(0);
  ctx.fillStyle = 'rgba(255,0,0,0.5)';
  ctx.fillRect(0, 0, 1, 1);
  ctx.endLayer();
  const rgba = ctx.getImageData(0, 0, 1, 1).data;
  if (calls !== 1 || rgba[0] || rgba[1] !== 255 || rgba[2] || Math.abs(rgba[3]-128) > 1)
    throw Error('matrix snapshot in straight RGBA ' + rgba);
  ctx.beginLayer({filter:[
    {name:'colorMatrix', type:'hueRotate', values:0},
    {name:'colorMatrix', type:'luminanceToAlpha'}
  ]});
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(1, 0, 1, 1);
  ctx.endLayer();
  const mask = ctx.getImageData(1, 0, 1, 1).data;
  if (mask[0] || mask[1] || mask[2] || Math.abs(mask[3]-182) > 1) throw Error('luminance ' + mask);
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_layer_matrix_errors_leave_the_stack_untouched() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 1)]) {
  const ctx = canvas.getContext('2d');
  ctx.globalAlpha = 0.25;
  ctx.save();
  for (const values of [null, undefined, [], [1,2], Array(20).fill(NaN), Array(20).fill(Infinity)]) {
    try { ctx.beginLayer({filter:[{name:'colorMatrix', values}]}); throw Error('accepted matrix'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  const sentinel = {};
  try {
    ctx.beginLayer({filter:{name:'colorMatrix', get values() { throw sentinel; }}});
    throw Error('lost exception');
  } catch(e) { if (e !== sentinel) throw e; }
  ctx.restore();
  if (ctx.globalAlpha !== 0.25) throw Error('stack changed');
  try { ctx.endLayer(); throw Error('unexpected layer'); }
  catch(e) { if (e.name !== 'InvalidStateError') throw e; }
}
"###).unwrap();
}

#[test]
fn canvas_layers_composite_once_and_restore_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(8, 2)]) {
  canvas.width = 8; canvas.height = 2;
  const ctx = canvas.getContext('2d');
  if (ctx.beginLayer.length || ctx.endLayer.length) throw Error('arity');
  ctx.translate(1, 0);
  ctx.fillStyle = '#ff0000';
  ctx.globalAlpha = 0.5;
  ctx.beginLayer();
  if (ctx.globalAlpha !== 1 || ctx.getTransform().e !== 1 || ctx.fillStyle !== '#ff0000')
    throw Error('inherited attributes');
  ctx.fillRect(0, 0, 4, 1);
  ctx.fillStyle = '#0000ff';
  ctx.fillRect(2, 0, 4, 1);
  ctx.beginLayer();
  ctx.clearRect(-1, 0, 8, 1);
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(5, 0, 1, 1);
  ctx.endLayer();
  ctx.clearRect(3, 0, 1, 1);
  ctx.resetTransform();
  ctx.endLayer();
  if (ctx.globalAlpha !== 0.5 || ctx.getTransform().e !== 1 || ctx.fillStyle !== '#ff0000')
    throw Error('restored attributes');
  const data = ctx.getImageData(0, 0, 8, 1).data;
  for (const [x, channel] of [[0, -1], [1, 0], [3, 2], [4, -1], [5, 2], [6, 1]]) {
    const pixel = data.slice(x * 4, x * 4 + 4);
    if (channel < 0 ? pixel[3] !== 0 : pixel[channel] !== 255 || Math.abs(pixel[3] - 128) > 1)
      throw Error('group pixel ' + x + ' = ' + pixel);
  }
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_layers_apply_filters_then_shadows_before_the_parent_clip() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(8, 2)]) {
  canvas.width = 8; canvas.height = 2;
  const ctx = canvas.getContext('2d', {alpha: false});
  ctx.fillStyle = 'white';
  ctx.fillRect(0, 0, 8, 2);
  ctx.beginPath();
  ctx.rect(2, 0, 2, 1);
  ctx.clip();
  ctx.beginPath();
  ctx.rect(1, 0, 2, 1);
  ctx.filter = 'invert(100%)';
  ctx.shadowOffsetX = 1;
  ctx.shadowColor = '#0000ff';
  ctx.beginLayer({filter: 'brightness(0%)'});
  if (ctx.filter !== 'none' || ctx.shadowOffsetX !== 0 || ctx.shadowColor !== 'rgba(0, 0, 0, 0)')
    throw Error('drawing attributes');
  ctx.fillStyle = 'red';
  ctx.fill();
  ctx.clearRect(2, 0, 1, 1);
  ctx.endLayer();
  if (ctx.filter !== 'invert(100%)' || ctx.shadowOffsetX !== 1 || ctx.shadowColor !== '#0000ff')
    throw Error('restored filter and shadow');
  const row = ctx.getImageData(0, 0, 4, 1).data;
  if (String(row) !== '255,255,255,255,255,255,255,255,0,0,255,255,255,255,255,255')
    throw Error('parent clip must follow group shadow ' + row);
  ctx.reset();
  ctx.filter = 'invert(100%)';
  ctx.beginLayer({filter: 'brightness(0%)'});
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  ctx.endLayer();
  if (String(ctx.getImageData(0, 0, 1, 1).data) !== '255,255,255,255')
    throw Error('inner filter must run before outer filter');
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_layer_stack_rejects_mismatches_and_bitmap_access_until_closed() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(4, 2)]) {
  const ctx = canvas.getContext('2d');
  const data = ctx.getImageData(0, 0, 1, 1);
  const target = new OffscreenCanvas(2, 2).getContext('2d');
  function invalid(action) {
    try { action(); } catch (e) { if (e.name === 'InvalidStateError') return; throw e; }
    throw Error('expected InvalidStateError for ' + action);
  }
  const sentinel = {};
  try { ctx.beginLayer({get filter() { throw sentinel; }}); throw Error('options getter'); }
  catch (e) { if (e !== sentinel) throw e; }
  invalid(() => ctx.endLayer());
  ctx.save();
  ctx.beginLayer();
  invalid(() => ctx.restore());
  ctx.save();
  invalid(() => ctx.endLayer());
  ctx.restore();
  invalid(() => ctx.getImageData(0, 0, 1, 1));
  invalid(() => ctx.putImageData(data, 0, 0));
  invalid(() => target.drawImage(canvas, 0, 0));
  invalid(() => target.createPattern(canvas, 'repeat'));
  if (canvas instanceof OffscreenCanvas) invalid(() => canvas.transferToImageBitmap());
  else {
    invalid(() => canvas.toDataURL());
    invalid(() => canvas.toBlob(() => {}));
  }
  ctx.fillRect(0, 0, 1, 1);
  ctx.endLayer();
  ctx.restore();
  if (ctx.getImageData(0, 0, 1, 1).data[3] !== 255) throw Error('lost layer');
  for (const reset of [() => ctx.reset(), () => { canvas.width = 3; }]) {
    ctx.beginLayer(); ctx.save(); ctx.beginLayer();
    ctx.fillRect(0, 0, 1, 1);
    reset();
    invalid(() => ctx.endLayer());
    ctx.restore();
    if (ctx.getImageData(0, 0, 1, 1).data[3] !== 0) throw Error('layer survived reset');
  }
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_filter_uses_css_syntax_and_saved_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(r###"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 16)]) {
  const ctx = canvas.getContext('2d');
  if (ctx.filter !== 'none') throw Error('initial filter');
  const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'filter');
  if (!desc.enumerable || desc.get.length !== 0 || desc.set.length !== 1) throw Error('binding');
  const sentinel = {};
  try { desc.set.call({}, {toString(){ throw sentinel; }}); throw Error('brand'); }
  catch (e) { if (!(e instanceof TypeError)) throw e; }
  const value = 'blur(  2px)  invert(20%)';
  ctx.filter = value;
  for (const bad of [null, undefined, '', 'unset', 'inherit', 'blur(4)', 'opacity(-1)', 'none blur(1px)']) {
    ctx.filter = bad;
    if (ctx.filter !== value) throw Error('changed on ' + bad);
  }
  ctx.save();
  ctx.filter = {toString() { return 'brightness(0%)'; }};
  ctx.save();
  ctx.filter = 'none';
  ctx.restore();
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  if (ctx.getImageData(0,0,1,1).data.join() !== '0,0,0,255') throw Error('saved filter');
  ctx.restore();
  if (ctx.filter !== value) throw Error('lost spelling');
  ctx.reset();
  if (ctx.filter !== 'none') throw Error('reset');
  ctx.filter = 'invert(100%)';
  canvas.width = canvas.width;
  if (ctx.filter !== 'none') throw Error('resize');
  ctx.fillStyle = 'red';
  ctx.fillRect(0,0,1,1);
  if (ctx.getImageData(0,0,1,1).data.join() !== '255,0,0,255') throw Error('stale filter');
}
"###).unwrap();
}

#[test]
fn canvas_filters_cover_geometry_images_and_text_before_shadows_and_clip() {
    let mut vm = new_storage_html_test_vm("https://canvas-drawing.test/");
    vm.eval(
        r###"
const src = new OffscreenCanvas(2, 2);
const paint = src.getContext('2d');
paint.fillStyle = 'red';
paint.fillRect(0,0,2,2);
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(48, 20)]) {
  const ctx = canvas.getContext('2d');
  const sample = (x,y) => ctx.getImageData(x,y,1,1).data;
  const check = (x,y,...expected) => {
    const data = sample(x,y);
    if (expected.some((v,i)=>Math.abs(v-data[i])>1)) throw Error(x + ',' + y + ' got ' + data);
  };
  ctx.fillStyle = 'red';
  ctx.filter = 'invert(100%) opacity(50%)';
  ctx.shadowOffsetX = 4;
  ctx.shadowColor = 'blue';
  ctx.fillRect(0, 0, 2, 2);
  check(0,0,0,255,255,128);
  check(4,0,0,0,255,128);
  ctx.shadowColor = 'transparent';
  ctx.globalAlpha = 0.5;
  ctx.drawImage(src, 10, 0);
  check(10,0,0,255,255,64);
  ctx.globalAlpha = 1;
  ctx.filter = 'brightness(0) invert(1)';
  ctx.beginPath();
  ctx.rect(15, 0, 3, 3);
  ctx.fill();
  check(16,1,255,255,255,255);
  ctx.font = '8px monospace';
  ctx.textBaseline = 'top';
  ctx.fillText('F', 20, 0);
  check(21,0,255,255,255,255);
  ctx.filter = 'opacity(0)';
  ctx.putImageData(paint.getImageData(0,0,1,1),30,0);
  check(30,0,255,0,0,255);
  ctx.reset();
  ctx.save();
  ctx.beginPath();
  ctx.rect(1,0,3,20);
  ctx.clip();
  ctx.filter = 'drop-shadow(3px 0 blue)';
  ctx.scale(2,1);
  ctx.fillStyle = 'red';
  ctx.fillRect(-1, 2, 1, 2);
  check(1,2,0,0,255,255);
  check(2,2,0,0,255,255);
  check(3,2,0,0,0,0);
  ctx.restore();
  ctx.filter = 'blur(1px)';
  ctx.fillStyle = 'red';
  ctx.fillRect(-2,8,2,4);
  const a = sample(0,10), b = sample(1,10);
  if (a[0] < 250 || a[3] <= b[3] || !b[3] || a[3] >= 128) throw Error('blur ' + a + '/' + b);
}
"###,
    )
    .unwrap();
}

#[test]
fn canvas_shapes_typographic_spaces_missing_from_the_font() {
    use base64::Engine;
    let mut vm = new_storage_html_test_vm("https://canvas-space.test/");
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem.ttf"
    ));
    let font = base64::engine::general_purpose::STANDARD.encode(bytes);
    vm.eval(&format!(
        r#"
const bytes = Uint8Array.from(atob('{font}'), c => c.charCodeAt(0));
document.fonts.add(new FontFace('Boxes', bytes));
document.fonts.add(new FontFace('Limited', bytes, {{unicodeRange:'U+0020-007E'}}));
"#
    ))
    .unwrap();
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(100, 50)]) {
  const ctx = canvas.getContext('2d');
  ctx.font = '40px Boxes';
  const eq = (actual, expected) => {
    if (!(Math.abs(actual - expected) < .02)) throw Error(actual + ' expected ' + expected);
  };
  for (const [space, advance] of [
    [' ', 24], ['\u2002', 20], ['\u2003', 40], ['\u2005', 10],
    ['\u2007', 24], ['\u2009', 8], ['\u3000', 40]
  ]) {
    const m = ctx.measureText(space + 'A');
    eq(m.width, advance + 24);
    eq(m.actualBoundingBoxLeft, -advance);
    eq(ctx.measureText('A' + space).actualBoundingBoxRight, 24);
  }
  ctx.fillText('\u3000A', 0, 40);
  const alpha = x => ctx.getImageData(x, 15, 1, 1).data[3];
  if (alpha(39) || !alpha(41) || !alpha(63) || alpha(65)) throw Error('space outline');
  ctx.letterSpacing = '1px';
  ctx.wordSpacing = '3px';
  eq(ctx.measureText('\u3000A').width, 66);
  eq(ctx.measureText(' A').width, 53);
  ctx.font = '40px monospace';
  const fallback = ctx.measureText('\u2002').width;
  ctx.font = '40px Limited';
  eq(ctx.measureText('\u2002').width, fallback);
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_uses_loaded_font_faces_for_measurement_and_paint() {
    use base64::Engine;
    let mut vm = new_storage_html_test_vm("https://canvas-font-source.test/");
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem.woff2"
    ));
    let font = base64::engine::general_purpose::STANDARD.encode(bytes);
    vm.eval(&format!(
        r#"
globalThis.contexts = [document.createElement('canvas'), new OffscreenCanvas(100, 50)]
  .map(canvas => canvas.getContext('2d'));
for (const ctx of contexts) ctx.font = '40px "Box Face"';
globalThis.fallback = contexts[0].measureText('A').width;
globalThis.face = new FontFace('Box Face', Uint8Array.from(atob('{font}'), c => c.charCodeAt(0)));
document.fonts.add(face);
"#
    ))
    .unwrap();
    vm.eval(
        r#"
if (face.status !== 'loaded' || fallback === 24) throw Error('font fixture');
const fonts = document.fonts;
Object.defineProperty(document, 'fonts', { get() { throw Error('author getter'); } });
for (const ctx of contexts) {
  const approx = (val, expected) => {
    if (Math.abs(val - expected) > 0.02) throw Error(val + ' expected ' + expected);
  };
  const tm = ctx.measureText('AA');
  approx(tm.width, 48);
  approx(tm.actualBoundingBoxAscent, 32);
  approx(tm.actualBoundingBoxRight, 48);
  approx(ctx.measureText('A\tA').width, 72);
  approx(ctx.measureText('A\u754cA').width, 48 + fallback);
  ctx.textAlign = 'center';
  ctx.fillText('AA', 50, 36, 24);
  const alpha = x => ctx.getImageData(x, 12, 1, 1).data[3];
  if (alpha(36) || !alpha(39) || !alpha(60) || alpha(63)) throw Error('fitted outlines');
  ctx.letterSpacing = '3px';
  ctx.wordSpacing = '2px';
  approx(ctx.measureText('A A').width, 72 + 9 + 2);
  ctx.letterSpacing = '0px';
  fonts.delete(face);
  approx(ctx.measureText('A').width, fallback);
  approx(tm.width, 48);
  fonts.add(face);
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_font_selection_tracks_segments_and_the_adopted_document() {
    use base64::Engine;
    let mut vm = new_storage_html_test_vm("https://canvas-font-family.test/");
    let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let narrow = encode(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem-narrow.ttf"
    )));
    let wide = encode(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../moli-layout/tests/fixtures/moli-ahem-wide.ttf"
    )));
    vm.eval(&format!(
        r#"
const bytes = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
globalThis.narrow = new FontFace('Segment', bytes('{narrow}'));
globalThis.wide = new FontFace('Segment', bytes('{wide}'), {{unicodeRange:'U+0042'}});
globalThis.bold = new FontFace('Segment', bytes('{wide}'), {{weight:'bold'}});
document.fonts.add(narrow);
document.fonts.add(wide);
document.fonts.add(bold);
"#
    ))
    .unwrap();
    vm.eval(
        r#"
const canvas = document.createElement('canvas');
const ctx = canvas.getContext('2d');
const check = expected => {
  const width = ctx.measureText('ABA').width;
  if (width !== expected) throw Error(width + ' expected ' + expected);
};
ctx.font = '40px Segment';
check(80);
ctx.save();
ctx.font = 'bold 40px Segment';
check(120);
ctx.restore();
check(80);
const frame = document.body.appendChild(document.createElement('iframe'));
const child = frame.contentDocument;
child.fonts.add(narrow);
child.adoptNode(canvas);
check(60);
document.adoptNode(canvas);
check(80);
"#,
    )
    .unwrap();
}

#[test]
fn canvas_small_caps_measure_the_same_glyphs_that_are_painted() {
    let mut vm = new_storage_html_test_vm("https://canvas-small-caps.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(128, 64)]) {
  canvas.width = 128;
  canvas.height = 64;
  const ctx = canvas.getContext('2d');
  ctx.font = '56px serif';
  const full = ctx.measureText('H');
  ctx.font = 'small-caps 56px serif';
  const small = ctx.measureText('h');
  if (small.width >= full.width || small.actualBoundingBoxAscent >= full.actualBoundingBoxAscent ||
      small.actualBoundingBoxDescent !== full.actualBoundingBoxDescent ||
      ctx.measureText('Hh').width !== full.width + small.width) throw Error('mixed sizes');
  function pixels(text) {
    ctx.clearRect(0, 0, 128, 64);
    ctx.fillText(text, 0, 50);
    return ctx.getImageData(0, 0, 128, 64).data;
  }
  const lower = pixels('h');
  const opaque = (x, y) => lower[(y * 128 + x) * 4 + 3] === 255;
  if (!opaque(2, 49) || opaque(2, 50) || !opaque(2, 50 - small.actualBoundingBoxAscent) ||
      opaque(2, 49 - small.actualBoundingBoxAscent)) throw Error('ink bounds');
  ctx.fontVariantCaps = 'all-small-caps';
  const upper = pixels('H');
  if (!lower.every((value, i) => value === upper[i])) throw Error('capital glyphs differ');
  ctx.fontVariantCaps = 'normal';
  if (ctx.measureText('h').width !== full.width) throw Error('normal width');
}
"#,
    )
    .unwrap();
}

#[test]
fn canvas_text_alignment_uses_the_same_anchor_for_metrics_and_pixels() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-anchor.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(128, 40)]) {
  canvas.width = 128;
  canvas.height = 40;
  const ctx = canvas.getContext('2d');
  if (ctx.direction !== 'inherit') throw Error('initial direction ' + ctx.direction);
  const {set} = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'direction');
  let converted = false;
  try { set.call({}, {toString() { converted = true; return 'rtl'; }}); throw Error('receiver'); }
  catch (e) { if (!(e instanceof TypeError) || converted) throw e; }
  ctx.direction = 'ltr';
  ctx.direction = 'RTL';
  if (ctx.direction !== 'ltr') throw Error('invalid enum');
  ctx.font = '16px monospace';
  if (!(ctx.measureText(' XX').actualBoundingBoxLeft < 0)) throw Error('leading space');
  const text = 'XXX';
  const first = ctx.measureText(text);
  const {width, actualBoundingBoxLeft: left, actualBoundingBoxRight: right} = first;
  if (!(left < right && width > 0)) throw Error('ink bounds');
  for (const key of ['actualBoundingBoxLeft', 'actualBoundingBoxRight']) {
    const desc = Object.getOwnPropertyDescriptor(TextMetrics.prototype, key);
    if (!desc.enumerable || desc.set || Object.hasOwn(first, key)) throw Error(key);
    try { desc.get.call({}); throw Error('bad metric receiver'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  function draw(align, direction, x, limit) {
    ctx.clearRect(0, 0, 128, 40);
    ctx.save();
    ctx.direction = direction;
    ctx.textAlign = align;
    if (limit) {
      ctx.translate(3, 1);
      ctx.fillText(text, x, 26, limit);
    } else {
      ctx.fillText(text, x, 26);
    }
    ctx.restore();
    const pixels = ctx.getImageData(0, 0, 128, 40).data;
    if (!pixels.some(Boolean)) throw Error('empty raster');
    return pixels.join(',');
  }
  for (const limit of [undefined, 20]) {
    const advance = limit ?? width;
    const start = draw('left', 'ltr', 8, limit);
    for (const [align, dir, factor] of [
        ['start', 'rtl', 1], ['end', 'ltr', 1], ['right', 'ltr', 1],
        ['end', 'rtl', 0], ['center', 'rtl', 0.5]]) {
      if (draw(align, dir, 8 + factor * advance, limit) !== start) throw Error([align, dir, limit]);
    }
  }
  if (ctx.direction !== 'ltr' || ctx.textAlign !== 'start') throw Error('restore');
  ctx.direction = 'rtl';
  const last = ctx.measureText(text);
  if (last.actualBoundingBoxLeft !== left + width || last.actualBoundingBoxRight !== right - width)
    throw Error('signed ink bounds');
  if (first.actualBoundingBoxLeft !== left || first.actualBoundingBoxRight !== right) throw Error('snapshot');
  ctx.reset();
  if (ctx.direction !== 'inherit') throw Error('reset');
}
const element = document.createElement('canvas');
document.body.appendChild(element);
const ctx = element.getContext('2d');
const ltr = ctx.measureText('hello');
element.dir = 'rtl';
const rtl = ctx.measureText('hello');
if (rtl.actualBoundingBoxLeft !== ltr.actualBoundingBoxLeft + ltr.width) throw Error('live dir');
const owner = document.createElement('canvas');
owner.dir = 'rtl';
const first = owner.transferControlToOffscreen();
owner.dir = 'ltr';
const transferred = structuredClone(first, {transfer: [first]});
const inherited = transferred.getContext('2d').measureText('hello');
if (!(inherited.actualBoundingBoxLeft > inherited.actualBoundingBoxRight)) throw Error('transferred dir');
"#,
    )
    .unwrap();
}

#[test]
fn canvas_text_spacing_tracks_the_current_font_and_native_drawing_state() {
    let mut vm = new_storage_html_test_vm("https://canvas-spacing.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(160, 40)]) {
  const ctx = canvas.getContext('2d');
  for (const key of ['letterSpacing', 'wordSpacing']) {
    const {get, set} = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), key);
    let conversions = 0;
    const value = { toString() { ++conversions; return '+1.50EM'; } };
    try { set.call({}, value); throw Error('missing receiver check'); }
    catch (e) { if (!(e instanceof TypeError) || conversions) throw e; }
    set.call(ctx, value);
    for (const invalid of ['normal', '10%', '1s', '3px 4px', Infinity]) ctx[key] = invalid;
    if (get.call(ctx) !== '1.5em' || conversions !== 1) throw Error(key + ' conversion');
    try { ctx[key] = Symbol(); throw Error('missing conversion error'); }
    catch (e) { if (!(e instanceof TypeError)) throw e; }
  }
  ctx.save();
  ctx.letterSpacing = ctx.wordSpacing = '0px';
  const text = 'a\u0301\t\ud83d\ude00\u00a0';
  const plain = ctx.measureText(text);
  ctx.restore();
  // Four graphemes, including two word separators.
  const snapshot = ctx.measureText(text);
  if (snapshot.width !== plain.width + 90) throw Error('spacing after restore');
  ctx.font = '20px serif';
  const large = ctx.measureText(text).width;
  ctx.letterSpacing = ctx.wordSpacing = '0px';
  if (large !== ctx.measureText(text).width + 180 || snapshot.width !== plain.width + 90)
    throw Error('font-relative spacing or metrics snapshot');
  ctx.letterSpacing = '2px';
  ctx.wordSpacing = '3px';
  ctx.reset();
  if (ctx.letterSpacing !== '0px' || ctx.wordSpacing !== '0px') throw Error('spacing after reset');
}
"#,
    )
    .expect("spacing should follow the canvas drawing state");
}

#[test]
fn canvas_text_spacing_positions_ink_before_fitting_the_whole_run() {
    let mut vm = new_storage_html_test_vm("https://canvas-spacing-ink.test/");
    vm.eval(
        r#"
for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(160, 40)]) {
  const ctx = canvas.getContext('2d');
  ctx.font = '16px monospace';
  ctx.textBaseline = 'top';
  for (const method of ['fillText', 'strokeText']) {
    function draw(scale = 1, limit = undefined) {
      ctx.resetTransform();
      ctx.clearRect(0, 0, 160, 40);
      ctx.translate(4, 2);
      ctx.scale(scale, 1);
      if (limit === undefined) ctx[method]('F F', 0, 0);
      else ctx[method]('F F', 0, 0, limit);
      return ctx.getImageData(0, 0, 160, 40).data;
    }
    const lastColumn = data => data.reduce((x, v, i) => v ? Math.max(x, (i >> 2) % 160) : x, -1);
    ctx.letterSpacing = ctx.wordSpacing = '0px';
    const normal = lastColumn(draw());
    const base = ctx.measureText('F F').width;
    ctx.letterSpacing = '2px';
    ctx.wordSpacing = '5px';
    if (normal < 0 || lastColumn(draw()) !== normal + 9) throw Error(method + ' glyph positions');
    if (ctx.measureText('F F').width !== base + 11) throw Error('trailing advance');
    const fitted = draw(1, (base + 11) / 2);
    const scaled = draw(0.5);
    if (!fitted.some(Boolean) || !fitted.every((v, i) => v === scaled[i]))
      throw Error(method + ' maxWidth');
  }
}
"#,
    )
    .expect("glyph advances should agree with measureText and maxWidth");
}

#[test]
fn canvas_text_max_width_condenses_the_run_around_the_anchor_without_stretching() {
    let mut vm = new_storage_html_test_vm("https://canvas-text-width.test/");
    vm.eval(
        r#"
const html = document.createElement('canvas');
html.width = 160;
html.height = 48;
for (const canvas of [html, new OffscreenCanvas(160, 48)]) {
  const ctx = canvas.getContext('2d');
  ctx.font = '16px monospace';
  ctx.textBaseline = 'top';
  const text = 'F F';
  const width = ctx.measureText(text).width;
  for (const method of ['fillText', 'strokeText']) {
    function draw(limit, scale = 1) {
      ctx.resetTransform();
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.translate(4, 2);
      ctx.scale(2, 2);
      if (limit === undefined) {
        ctx.translate(6, 3);
        ctx.scale(scale, 1);
        ctx[method](text, 0, 0);
      } else {
        ctx[method](text, 6, 3, limit);
      }
      return ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    }
    const same = (a, b) => a.every((value, i) => value === b[i]);
    const normal = draw();
    const narrow = draw(width / 2);
    if (!narrow.some(v => v) || same(narrow, normal) || !same(narrow, draw(undefined, 0.5))) {
      throw Error(method + ' did not fit the full advance at the given anchor');
    }
    if (!same(draw(width * 2), normal) || ctx.measureText(text).width !== width) {
      throw Error(method + ' stretched the run or changed its metrics');
    }
    ctx.save();
    ctx.globalCompositeOperation = 'copy';
    ctx[method]('', 6, 3, 1);
    if (ctx.getImageData(0, 0, canvas.width, canvas.height).data.some(v => v)) {
      throw Error(method + ' skipped compositing an empty run');
    }
    ctx.restore();
  }
}
"#,
    )
    .expect("maxWidth should only shrink the glyphs along the local x axis");
}

#[test]
fn canvas_context_text_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://canvas-context-text-methods-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value && typeof value === 'object' && 'width' in value ? 'ok' : String(value);
    } catch (error) {
      return error && error.name;
    }
  };

  const canvas = document.createElement('canvas');
  canvas.width = 48;
  canvas.height = 24;
  const ctx = canvas.getContext('2d');
  ctx.font = '12px Arial';
  ctx.fillStyle = 'red';
  const blank = canvas.toDataURL();

  const textObject = { toString() { return 'Hi'; } };
  const fillObject = probe(() => ctx.fillText(textObject, { valueOf() { return 2; } }, 12));
  const afterFillObject = canvas.toDataURL() !== blank;
  const afterGoodFill = canvas.toDataURL();
  const fillMissing = probe(() => ctx.fillText());
  const fillSymbol = probe(() => ctx.fillText(Symbol('text'), 2, 12));
  const fillBadNumber = probe(() => ctx.fillText('Hi', Symbol('x'), 12));
  const afterBadFill = canvas.toDataURL() === afterGoodFill;

  const strokeObject = probe(() => ctx.strokeText({ toString() { return 'Ok'; } }, 4, { valueOf() { return 12; } }, 100));
  const afterGoodStroke = canvas.toDataURL();
  const strokeThrow = probe(() => ctx.strokeText({ toString() { throw new RangeError('stroke'); } }, 4, 12));
  const afterBadStroke = canvas.toDataURL() === afterGoodStroke;

  const measureObject = probe(() => ctx.measureText({ toString() { return 'Hi'; } }));
  const measured = ctx.measureText('Hi').width > 0;
  const measureMissing = probe(() => ctx.measureText());
  const measureSymbol = probe(() => ctx.measureText(Symbol('measure')));

  const offscreen = new OffscreenCanvas(48, 24).getContext('2d');
  offscreen.font = '12px Arial';
  const offscreenMeasure = offscreen.measureText({ toString() { return 'Hi'; } }).width > 0;
  const offscreenFill = probe(() => offscreen.fillText({ toString() { return 'Hi'; } }, 2, 12));

  return JSON.stringify({
    fillObject,
    afterFillObject,
    fillMissing,
    fillSymbol,
    fillBadNumber,
    afterBadFill,
    strokeObject,
    strokeThrow,
    afterBadStroke,
    measureObject,
    measured,
    measureMissing,
    measureSymbol,
    offscreenMeasure,
    offscreenFill
  });
})()
"#,
        )
        .expect("canvas context text method WebIDL boundary should evaluate");

    assert_eq!(
        result,
        r#"{"fillObject":"undefined","afterFillObject":true,"fillMissing":"TypeError","fillSymbol":"TypeError","fillBadNumber":"TypeError","afterBadFill":true,"strokeObject":"undefined","strokeThrow":"RangeError","afterBadStroke":true,"measureObject":"ok","measured":true,"measureMissing":"TypeError","measureSymbol":"TypeError","offscreenMeasure":true,"offscreenFill":"undefined"}"#
    );
}

#[test]
fn canvas_bitmap_font_follows_drawing_state_and_uses_the_shorthand_size() {
    let mut vm = new_storage_html_test_vm("https://canvas-font-state.test/");
    let result = vm.eval(r#"
        (() => {
          for (const canvas of [document.createElement("canvas"), new OffscreenCanvas(64, 48)]) {
            const ctx = canvas.getContext("2d");
            const width = () => ctx.measureText("F").width;
            const ink = () => {
              ctx.clearRect(0, 0, 64, 48);
              ctx.fillText("F", 0, 32);
              return ctx.getImageData(0, 0, 64, 48).data.filter(x => x).length;
            };
            const base = width(), pixels = ink();
            if (ctx.font !== "10px sans-serif") return "initial font";
            if (!base || !pixels) return "empty";
            for (const size of [16, 16, 24, 16, 24, 32, 16]) {
              const value = size + "px serif";
              ctx.font = value;
              if (ctx.font !== value || width() !== size / 8 * base) return "switch";
            }
            const font = "italic calc(16px + 8px)/32px serif";
            ctx.font = font;
            if (ctx.font !== "italic 24px serif") return "computed font";
            ctx.save();
            ctx.font = "1em / 32px serif";
            if (width() !== base) return "line-height";
            ctx.save();
            ctx.font = "12pt serif";
            if (width() !== 2 * base) return "pt";
            ctx.restore();
            if (width() !== base) return "relative";
            ctx.restore();
            if (ctx.font !== "italic 24px serif" || width() !== 3 * base || ink() !== 9 * pixels) return "restore";
            ctx.save();
            canvas.width += 1;
            ctx.restore();
            if (ctx.font !== "10px sans-serif" || width() !== base || ink() !== pixels) return "resize";
          }
          return "ok";
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn html_canvas_fill_text_changes_export_and_measure_text_scales_with_font() {
    let mut vm = new_storage_test_vm("https://canvas-fill-text.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 96;
  canvas.height = 48;
  const ctx = canvas.getContext('2d');
  const blank = canvas.toDataURL();
  ctx.font = '16px Arial';
  const small = ctx.measureText('Hi').width;
  ctx.fillText('Hi', 2, 18);
  ctx.font = '32px Arial';
  const large = ctx.measureText('Hi').width;
  return JSON.stringify({
    changed: blank !== canvas.toDataURL(),
    small,
    large
  });
})()
"#,
        )
        .expect("canvas fillText should evaluate");

    let value: serde_json::Value =
        serde_json::from_str(&result).expect("canvas fillText result should be valid json");
    assert_eq!(value["changed"], true);
    assert!(value["small"].as_f64().unwrap_or_default() > 0.0);
    assert!(
        value["large"].as_f64().unwrap_or_default() > value["small"].as_f64().unwrap_or_default()
    );
}

#[test]
fn html_canvas_put_and_get_image_data_round_trip_pixels() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-round-trip.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 2;
  const blank = canvas.toDataURL();
  const ctx = canvas.getContext('2d');
  const data = new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255,
    0, 0, 255, 255,
    255, 255, 0, 255
  ]);
  ctx.putImageData(new ImageData(data, 2, 2), 0, 0);
  return JSON.stringify({
    changed: blank !== canvas.toDataURL(),
    pixels: Array.from(ctx.getImageData(0, 0, 2, 2).data)
  });
})()
"#,
        )
        .expect("canvas imageData round trip should evaluate");

    assert_eq!(
        result,
        r#"{"changed":true,"pixels":[255,0,0,255,0,255,0,255,0,0,255,255,255,255,0,255]}"#
    );
}

#[test]
fn image_data_declarations_keep_view_dimensions_and_storage_identity() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const bytes = new Uint8ClampedArray(32);
        const view = bytes.subarray(4, 28);
        view[0] = 37;
        const supplied = new ImageData(view, 2);
        const blank = new ImageData(2, 3);
        const clone = structuredClone(supplied);
        for (const value of [supplied, blank, clone]) {
            if (value.width !== 2 || value.height !== 3 || value.data.length !== 24) return 'dimensions';
            if (value.pixelFormat !== 'rgba-unorm8' || value.colorSpace !== 'srgb') return 'format';
        }
        if (supplied.data !== view || blank.data[0] !== 0) return 'constructor';
        view[0] = 64;
        if (clone.data[0] !== 37 || supplied.data[0] !== 64) return 'clone';
        return 'ok';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn image_data_constructor_converts_settings_before_validating_dimensions() {
    let mut vm = new_storage_html_test_vm("https://image-data-size-conversion.test/");
    let result = vm.eval(r##"
        (() => {
            const data = new Uint8ClampedArray(8);
            for (const [error, args] of [
              ['TypeError', []], ['TypeError', [1]], ['TypeError', [data]], ['TypeError', [1,1,{},{}]],
              ['TypeError', [0, Symbol()]], ['TypeError', [0, 1, {colorSpace:'bogus'}]],
              ['IndexSizeError', [0.5, 1]], ['IndexSizeError', [data, 1, 3]],
              ['InvalidStateError', [new Uint8ClampedArray(0), 1]],
              ['InvalidStateError', [new Uint8ClampedArray(3), 1]]
            ]) {
              try { new ImageData(...args); return 'accepted ' + error; }
              catch (e) { if (e.name !== error) return e.name; }
            }
            const marker = {};
            try { new ImageData(data, 3, 1, {get colorSpace() {throw marker;}}); return 'settings'; }
            catch (e) { if (e !== marker) return 'order'; }
            const size = new ImageData(2**32+1, 1);
            const view = new ImageData(data, 1, 2, {colorSpace:'display-p3'});
            return size.width === 1 && view.data === data && view.height === 2 && view.colorSpace === 'display-p3' ? 'ok' : 'storage';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn html_image_data_private_slots_ignore_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-declared-slots.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  const image = new ImageData(new Uint8ClampedArray([
    1, 2, 3, 4,
    5, 6, 7, 8
  ]), 2, 1, { colorSpace: 'display-p3' });
  const initialOwnSlots = Object.getOwnPropertyNames(image)
    .filter(name => name.startsWith('__moliImageData'))
    .sort();

  ImageData.prototype.__moliImageDataWidth = 1;
  ImageData.prototype.__moliImageDataHeight = 1;
  ImageData.prototype.__moliImageDataColorSpace = 'srgb';
  ImageData.prototype.__moliImageDataPixelFormat = 'rgba-unorm8';
  ImageData.prototype.__moliImageDataData = new Uint8ClampedArray([9, 9, 9, 9]);
  ImageData.prototype.__moliImageDataBrand = true;
  Object.defineProperties(image, {
    __moliImageDataWidth: { value: 99, configurable: true },
    __moliImageDataHeight: { value: 99, configurable: true },
    __moliImageDataColorSpace: { value: 'srgb', configurable: true },
    __moliImageDataPixelFormat: { value: 'bad-format', configurable: true },
    __moliImageDataData: {
      value: new Uint8ClampedArray([9, 9, 9, 9]),
      configurable: true
    },
    __moliImageDataBrand: { value: true, configurable: true }
  });
  const pollutedOwnSlots = Object.getOwnPropertyNames(image)
    .filter(name => name.startsWith('__moliImageData'))
    .sort();
  const fake = Object.create(ImageData.prototype);
  Object.assign(fake, {
    __moliImageDataWidth: 1,
    __moliImageDataHeight: 1,
    __moliImageDataColorSpace: 'srgb',
    __moliImageDataPixelFormat: 'rgba-unorm8',
    __moliImageDataData: new Uint8ClampedArray([9, 9, 9, 9]),
    __moliImageDataBrand: true
  });
  const fakeGetterResults = [
    'width',
    'height',
    'data',
    'colorSpace',
    'pixelFormat'
  ].map(name => probe(() =>
    Object.getOwnPropertyDescriptor(ImageData.prototype, name).get.call(fake)
  ));
  function descriptorSummary(name) {
    const descriptor = Object.getOwnPropertyDescriptor(ImageData.prototype, name);
    return [
      name,
      typeof descriptor.get,
      descriptor.get ? descriptor.get.name : "",
      descriptor.get ? descriptor.get.length : -1,
      typeof descriptor.set,
      descriptor.set ? descriptor.set.name : "",
      descriptor.set ? descriptor.set.length : -1,
      descriptor.enumerable,
      descriptor.configurable,
      Object.hasOwn(image, name)
    ].join(':');
  }

  const canvas = document.createElement('canvas');
  canvas.width = 1;
  canvas.height = 1;
  const ctx = canvas.getContext('2d');

  return JSON.stringify({
    initialOwnSlots,
    pollutedOwnSlots,
    real: [
      image.width,
      image.height,
      image.colorSpace,
      image.pixelFormat,
      Array.from(image.data).join(',')
    ].join('|'),
    descriptors: [
      descriptorSummary('width'),
      descriptorSummary('height'),
      descriptorSummary('data'),
      descriptorSummary('colorSpace'),
      descriptorSummary('pixelFormat')
    ],
    fakeGetterResults,
    fakePut: probe(() => ctx.putImageData(fake, 0, 0)),
    realPut: probe(() => ctx.putImageData(image, 0, 0))
  });
})()
"#,
        )
        .expect("ImageData private slots should evaluate");

    assert_eq!(
        result,
        r#"{"initialOwnSlots":[],"pollutedOwnSlots":["__moliImageDataBrand","__moliImageDataColorSpace","__moliImageDataData","__moliImageDataHeight","__moliImageDataPixelFormat","__moliImageDataWidth"],"real":"2|1|display-p3|rgba-unorm8|1,2,3,4,5,6,7,8","descriptors":["width:function:get width:0:undefined::-1:true:true:false","height:function:get height:0:undefined::-1:true:true:false","data:function:get data:0:undefined::-1:true:true:false","colorSpace:function:get colorSpace:0:undefined::-1:true:true:false","pixelFormat:function:get pixelFormat:0:undefined::-1:true:true:false"],"fakeGetterResults":["TypeError","TypeError","TypeError","TypeError","TypeError"],"fakePut":"TypeError","realPut":"ok"}"#
    );
}

#[test]
fn canvas_and_clone_create_image_data_after_constructor_replacement() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm.eval(r###"
    (() => {

        const Native = ImageData;
        const input = new Native(new Uint8ClampedArray([10, 20, 30, 255]), 1, 1, {colorSpace:'display-p3'});
        const ctx = new OffscreenCanvas(2, 1).getContext('2d');
        ctx.fillStyle = '#ff0000';
        ctx.fillRect(0, 0, 1, 1);
        let calls = 0;
        globalThis.ImageData = function() { ++calls; throw Error('public constructor'); };
        const empty = ctx.createImageData(2, 1);
        const pixels = ctx.getImageData(0, 0, 1, 1);
        const copy = structuredClone(input);
        for (const data of [empty, pixels, copy]) {
            if (Object.getPrototypeOf(data) !== Native.prototype) return 'prototype';
            if (data.pixelFormat !== 'rgba-unorm8' || !(data.data instanceof Uint8ClampedArray)) return 'format';
        }
        if (empty.width !== 2 || empty.data.some(x => x)) return 'blank';
        if (pixels.data.join() !== '255,0,0,255') return 'readback';
        input.data[0] = 0;
        return !calls && copy.colorSpace === 'display-p3' && copy.data[0] === 10 ? 'ok' : 'clone';
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn html_structured_clone_image_data_preserves_interface_and_pixels() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-structured-clone.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = new ImageData(new Uint8ClampedArray([1, 2, 3, 4]), 1, 1);
  const clone = structuredClone(source);
  clone.data[0] = 128;
  return [
    '' + clone,
    clone.width,
    clone.height,
    clone.colorSpace,
    Array.from(source.data).join(','),
    Array.from(clone.data).join(',')
  ].join('|');
})()
"#,
        )
        .expect("ImageData structuredClone should evaluate");

    assert_eq!(result, "[object ImageData]|1|1|srgb|1,2,3,4|128,2,3,4");
}

#[test]
fn html_canvas_put_image_data_honors_dirty_rect() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-dirty-rect.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 2;
  const ctx = canvas.getContext('2d');
  const data = new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255,
    0, 0, 255, 255,
    255, 255, 0, 255
  ]);
  ctx.putImageData(new ImageData(data, 2, 2), 0, 0, 1, 0, 1, 2);
  return JSON.stringify(Array.from(ctx.getImageData(0, 0, 2, 2).data));
})()
"#,
        )
        .expect("canvas putImageData dirty rect should evaluate");

    assert_eq!(result, "[0,0,0,0,0,255,0,255,0,0,0,0,255,255,0,255]");
}

#[test]
fn html_canvas_image_data_methods_parse_webidl_enforce_range_long() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return callback();
    } catch (error) {
      return error && error.name;
    }
  };

  const canvas = document.createElement('canvas');
  canvas.width = 3;
  canvas.height = 3;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 3, 3);

  const created = probe(() => {
    const value = ctx.createImageData({ valueOf() { return -2.8; } }, "3.9");
    return `${value.width}:${value.height}`;
  });
  const createZero = probe(() => ctx.createImageData(0, 1));
  const createSymbol = probe(() => ctx.createImageData(Symbol('width'), 1));
  const getNegative = probe(() => {
    const data = ctx.getImageData(2, 2, -2, -2);
    return [data.width, data.height, Array.from(data.data).join(',')].join('|');
  });
  const getMissing = probe(() => ctx.getImageData(0, 0, 1));
  const getNan = probe(() => ctx.getImageData(NaN, 0, 1, 1));
  const getZero = probe(() => ctx.getImageData(0, 0, 0, 1));
  const constructorOversized = probe(() => new ImageData(23171, 23171));
  const getOversized = probe(() => ctx.getImageData(0, 0, 23171, 23171));

  const putCanvas = document.createElement('canvas');
  putCanvas.width = 3;
  putCanvas.height = 1;
  const putCtx = putCanvas.getContext('2d');
  const source = new ImageData(new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255,
    0, 0, 255, 255
  ]), 3, 1);
  putCtx.putImageData(source, { valueOf() { return 1.8; } }, "0.9");
  const putCoerced = Array.from(putCtx.getImageData(0, 0, 3, 1).data).join(',');
  const beforeBadPut = putCoerced;
  const putSymbol = probe(() => putCtx.putImageData(source, Symbol('dx'), 0));
  const afterBadPut = Array.from(putCtx.getImageData(0, 0, 3, 1).data).join(',') === beforeBadPut;

  const dirtyCanvas = document.createElement('canvas');
  dirtyCanvas.width = 2;
  dirtyCanvas.height = 1;
  const dirtyCtx = dirtyCanvas.getContext('2d');
  dirtyCtx.putImageData(new ImageData(new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255
  ]), 2, 1), 0, 0, 1, 0, -1, 1);
  const dirtyNegative = Array.from(dirtyCtx.getImageData(0, 0, 2, 1).data).join(',');
  const putPlainObject = probe(() => putCtx.putImageData({}, 0, 0));

  return JSON.stringify({
    created,
    createZero,
    createSymbol,
    getNegative,
    getMissing,
    getNan,
    getZero,
    constructorOversized,
    getOversized,
    putCoerced,
    putSymbol,
    afterBadPut,
    dirtyNegative,
    putPlainObject
  });
})()
"#,
        )
        .expect("canvas ImageData WebIDL boundaries should evaluate");

    assert_eq!(
        result,
        r#"{"created":"2:3","createZero":"IndexSizeError","createSymbol":"TypeError","getNegative":"2|2|255,0,0,255,255,0,0,255,255,0,0,255,255,0,0,255","getMissing":"TypeError","getNan":"TypeError","getZero":"IndexSizeError","constructorOversized":"RangeError","getOversized":"RangeError","putCoerced":"0,0,0,0,255,0,0,255,0,255,0,255","putSymbol":"TypeError","afterBadPut":true,"dirtyNegative":"255,0,0,255,0,0,0,0","putPlainObject":"TypeError"}"#
    );
}

#[test]
fn html_canvas_get_image_data_out_of_bounds_returns_transparent_black() {
    let mut vm = new_storage_test_vm("https://canvas-image-data-out-of-bounds.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 1;
  canvas.height = 1;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  return JSON.stringify(Array.from(ctx.getImageData(-1, -1, 2, 2).data));
})()
"#,
        )
        .expect("canvas getImageData out-of-bounds should evaluate");

    assert_eq!(result, "[0,0,0,0,0,0,0,0,0,0,0,0,255,0,0,255]");
}

#[test]
fn html_canvas_transfer_reserves_the_placeholder() {
    let mut vm = new_storage_html_test_vm("https://canvas-transfer.test/");
    vm.eval(
        r#"
const invalidState = (fn, Exception = DOMException) => {
    try { fn(); }
    catch (e) {
        if (e instanceof Exception && e.name === 'InvalidStateError') return;
        throw e;
    }
    throw Error('expected InvalidStateError');
};
const frame = document.body.appendChild(document.createElement('iframe'));
for (const doc of [document, frame.contentDocument]) {
    const make = () => doc.createElement('canvas');
    const {getContext, transferControlToOffscreen: transfer} = HTMLCanvasElement.prototype;
    const c = make();
    c.width = 3;
    c.height = 2;
    if (getContext.call(c, 'placeholder') !== null) throw Error('unknown context');
    const o = transfer.call(c);
    invalidState(() => transfer.call(c));
    for (const id of ['2d', 'webgl', 'webgl2', 'bitmaprenderer', 'unknown']) {
        invalidState(() => getContext.call(c, id));
        if (id === 'unknown') continue;
        const other = make();
        const ctx = getContext.call(other, id);
        if (!ctx) throw Error(id);
        invalidState(() => transfer.call(other));
        if (getContext.call(other, id) !== ctx) throw Error('lost ' + id);
    }
    invalidState(() => { c.width = 3; }, doc.defaultView.DOMException);
    invalidState(() => { c.height = 5; }, doc.defaultView.DOMException);
    if (c.width !== 3 || c.height !== 2) throw Error('size changed');
    c.setAttribute('width', '9');
    if (c.getAttribute('width') !== '9' || o.width !== 3) throw Error('content attribute');
    const moved = structuredClone(o, {transfer: [o]});
    invalidState(() => transfer.call(c));
    if (moved.getContext('2d').canvas !== moved) throw Error('offscreen context');
}
frame.remove();
"#,
    )
    .unwrap();
}

#[test]
fn html_canvas_transfer_during_argument_conversion() {
    let mut vm = new_storage_html_test_vm("https://canvas-transfer-conversion.test/");
    vm.eval(
        r#"
for (const operation of ['width', 'contextId', '2d', 'bitmaprenderer']) {
    const c = document.createElement('canvas');
    let offscreen;
    function transfer() { offscreen = c.transferControlToOffscreen(); }
    try {
        if (operation === 'width') {
            c.width = {valueOf() { transfer(); return 5; }};
        } else if (operation === 'contextId') {
            c.getContext({toString() { transfer(); return '2d'; }});
        } else {
            c.getContext(operation, {get alpha() { transfer(); return true; }});
        }
        throw Error('operation succeeded: ' + operation);
    } catch (e) {
        if (!offscreen || !(e instanceof DOMException) || e.name !== 'InvalidStateError') throw e;
    }
    if (c.width !== 300 || offscreen.width !== 300) throw Error('width changed');
    try { c.getContext('2d'); throw Error('lost placeholder'); }
    catch (e) { if (e.name !== 'InvalidStateError') throw e; }
}
"#,
    )
    .unwrap();
}

#[test]
fn html_canvas_dimension_reset_clears_backing_store() {
    let mut vm = new_storage_test_vm("https://canvas-dimension-reset.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 4;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 4, 4);
  canvas.width = 4;
  return JSON.stringify(Array.from(ctx.getImageData(0, 0, 1, 1).data));
})()
"#,
        )
        .expect("canvas dimension reset should evaluate");

    assert_eq!(result, "[0,0,0,0]");
}

#[test]
fn html_canvas_dimension_setters_parse_webidl_unsigned_long() {
    let mut vm = new_storage_test_vm("https://canvas-dimension-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return error && error.name;
    }
  };
  const canvas = document.createElement('canvas');
  canvas.width = null;
  const widthNull = `${canvas.width}:${canvas.getAttribute('width')}`;
  canvas.height = undefined;
  const heightUndefined = `${canvas.height}:${canvas.getAttribute('height')}`;
  canvas.width = { valueOf() { return 7.9; } };
  const widthObject = `${canvas.width}:${canvas.getAttribute('width')}`;
  canvas.height = { toString() { return '5.9'; } };
  const heightObject = `${canvas.height}:${canvas.getAttribute('height')}`;

  const ctx = canvas.getContext('2d');
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  const beforeSymbol = canvas.toDataURL();
  const widthSymbol = probe(() => { canvas.width = Symbol('width'); });
  const afterWidthSymbol = `${canvas.width}:${canvas.toDataURL() === beforeSymbol}`;
  const heightThrow = probe(() => {
    canvas.height = { valueOf() { throw new RangeError('height'); } };
  });
  const afterHeightThrow = `${canvas.height}:${canvas.toDataURL() === beforeSymbol}`;

  return JSON.stringify({
    widthNull,
    heightUndefined,
    widthObject,
    heightObject,
    widthSymbol,
    afterWidthSymbol,
    heightThrow,
    afterHeightThrow
  });
})()
"#,
        )
        .expect("canvas dimension WebIDL boundary should evaluate");

    assert_eq!(
        result,
        r#"{"widthNull":"0:0","heightUndefined":"0:0","widthObject":"7:7","heightObject":"5:5","widthSymbol":"TypeError","afterWidthSymbol":"7:true","heightThrow":"RangeError","afterHeightThrow":"5:true"}"#
    );
}

#[test]
fn offscreen_canvas_2d_pixels_round_trip_and_reset() {
    let mut vm = new_storage_test_vm("https://offscreen-canvas-2d-round-trip.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = new OffscreenCanvas(2, 2);
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 2, 2);
  const before = Array.from(ctx.getImageData(0, 0, 1, 1).data);
  canvas.width = 2;
  const after = Array.from(ctx.getImageData(0, 0, 1, 1).data);
  return JSON.stringify({
    shape: [
      canvas instanceof OffscreenCanvas,
      typeof ctx.fillRect,
      typeof ctx.getImageData
    ],
    before,
    after
  });
})()
"#,
        )
        .expect("offscreen canvas 2d surface should evaluate");

    assert_eq!(
        result,
        r#"{"shape":[true,"function","function"],"before":[0,255,0,255],"after":[0,0,0,0]}"#
    );
}

#[test]
fn offscreen_canvas_dimensions_use_private_slots_for_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://offscreen-canvas-private-slots.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const canvas = new OffscreenCanvas(2, 2);
  const internalNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith('__moliOffscreenCanvas'))
    .sort()
    .join(',');

  const initialOwnSlots = internalNames(canvas);
  OffscreenCanvas.prototype.__moliOffscreenCanvasWidth = -100;
  OffscreenCanvas.prototype.__moliOffscreenCanvasHeight = -100;
  OffscreenCanvas.prototype.__moliOffscreenCanvasBrand = true;
  const before = `${canvas.width}:${canvas.height}`;
  const descriptorShape = name => {
    const descriptor = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, name);
    return [
      typeof descriptor.get,
      descriptor.get.name,
      descriptor.get.length,
      typeof descriptor.set,
      descriptor.set.name,
      descriptor.set.length,
      descriptor.enumerable,
      descriptor.configurable,
      Object.prototype.hasOwnProperty.call(canvas, name)
    ].join(':');
  };
  const widthDescriptor = descriptorShape('width');
  const heightDescriptor = descriptorShape('height');

  canvas.width = 3;
  canvas.height = 4;
  const afterSetter = `${canvas.width}:${canvas.height}`;
  const ownSlotsAfterSetter = internalNames(canvas);

  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 3, 4);
  const beforeSpoofPixel = Array.from(ctx.getImageData(2, 3, 1, 1).data).join(',');

  canvas.__moliOffscreenCanvasWidth = -200;
  canvas.__moliOffscreenCanvasHeight = -200;
  canvas.__moliOffscreenCanvasBrand = true;
  const afterSpoof = [
    canvas.width,
    canvas.height,
    Array.from(ctx.getImageData(2, 3, 1, 1).data).join(','),
    internalNames(canvas)
  ].join(':');

  const widthDescriptorObject = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, 'width');
  const fake = Object.assign(Object.create(OffscreenCanvas.prototype), {
    __moliOffscreenCanvasWidth: 1,
    __moliOffscreenCanvasHeight: 1,
    __moliOffscreenCanvasBrand: true
  });
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return error.constructor.name;
    }
  };
  const invalidExport = OffscreenCanvas.prototype.convertToBlob.call(fake);
  invalidExport.catch(error => { globalThis.__offscreenFakePromiseRejection = error instanceof TypeError; });
  const fakeResults = [
    probe(() => widthDescriptorObject.get.call(fake)),
    probe(() => widthDescriptorObject.set.call(fake, 5)),
    probe(() => OffscreenCanvas.prototype.getContext.call(fake, '2d')),
    probe(() => invalidExport)
  ].join(',');

  return JSON.stringify({
    initialOwnSlots,
    before,
    afterSetter,
    ownSlotsAfterSetter,
    beforeSpoofPixel,
    afterSpoof,
    widthDescriptor,
    heightDescriptor,
    fakeResults,
    fakeSlots: internalNames(fake),
    instance: canvas instanceof OffscreenCanvas
  });
})()
"#,
        )
        .expect("OffscreenCanvas dimensions should resist reflection and spoofing");

    assert_eq!(
        result,
        r#"{"initialOwnSlots":"","before":"2:2","afterSetter":"3:4","ownSlotsAfterSetter":"","beforeSpoofPixel":"0,255,0,255","afterSpoof":"3:4:0,255,0,255:__moliOffscreenCanvasBrand,__moliOffscreenCanvasHeight,__moliOffscreenCanvasWidth","widthDescriptor":"function:get width:0:function:set width:1:true:true:false","heightDescriptor":"function:get height:0:function:set height:1:true:true:false","fakeResults":"TypeError,TypeError,TypeError,[object Promise]","fakeSlots":"__moliOffscreenCanvasBrand,__moliOffscreenCanvasHeight,__moliOffscreenCanvasWidth","instance":true}"#
    );
    assert_eq!(vm.eval("__offscreenFakePromiseRejection").unwrap(), "true");
}

#[test]
fn offscreen_canvas_dimensions_parse_webidl_enforce_range() {
    let mut vm = new_storage_test_vm("https://offscreen-canvas-dimensions-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return error && error.name;
    }
  };

  const constructed = new OffscreenCanvas({ valueOf() { return 7.8; } }, "5.9");
  const constructorMissing = probe(() => new OffscreenCanvas());
  const constructorSymbol = probe(() => new OffscreenCanvas(Symbol('width'), 1));
  const constructorNegative = probe(() => new OffscreenCanvas(-1, 1));
  const constructorNan = probe(() => new OffscreenCanvas(NaN, 1));

  const canvas = new OffscreenCanvas(2, 2);
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 1, 1);
  const beforeResize = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
  canvas.width = { valueOf() { return 3.8; } };
  const afterGoodWidth = [
    canvas.width,
    Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',')
  ].join(':');

  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 1, 1);
  const beforeBad = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
  const widthSymbol = probe(() => { canvas.width = Symbol('width'); });
  const afterWidthSymbol = [
    canvas.width,
    Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',') === beforeBad
  ].join(':');
  const heightThrow = probe(() => {
    canvas.height = { valueOf() { throw new RangeError('height'); } };
  });
  const afterHeightThrow = [
    canvas.height,
    Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',') === beforeBad
  ].join(':');
  const widthUndefined = probe(() => { canvas.width = undefined; });
  const widthOutOfRange = probe(() => { canvas.width = 4294967296; });

  canvas.height = "4.9";

  return JSON.stringify({
    constructed: `${constructed.width}:${constructed.height}`,
    constructorMissing,
    constructorSymbol,
    constructorNegative,
    constructorNan,
    beforeResize,
    afterGoodWidth,
    widthSymbol,
    afterWidthSymbol,
    heightThrow,
    afterHeightThrow,
    widthUndefined,
    widthOutOfRange,
    heightAfterString: canvas.height
  });
})()
"#,
        )
        .expect("OffscreenCanvas dimension WebIDL boundary should evaluate");

    assert_eq!(
        result,
        r#"{"constructed":"7:5","constructorMissing":"TypeError","constructorSymbol":"TypeError","constructorNegative":"TypeError","constructorNan":"TypeError","beforeResize":"0,255,0,255","afterGoodWidth":"3:0,0,0,0","widthSymbol":"TypeError","afterWidthSymbol":"3:true","heightThrow":"RangeError","afterHeightThrow":"2:true","widthUndefined":"TypeError","widthOutOfRange":"TypeError","heightAfterString":4}"#
    );
}

#[test]
fn html_canvas_transform_methods_exist_and_draw_image_scales_canvas_sources() {
    let mut vm = new_storage_test_vm("https://canvas-transform-and-draw-image.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = document.createElement('canvas');
  source.width = 1;
  source.height = 1;
  const sourceCtx = source.getContext('2d');
  sourceCtx.fillStyle = '#00ff00';
  sourceCtx.fillRect(0, 0, 1, 1);

  const canvas = document.createElement('canvas');
  canvas.width = 4;
  canvas.height = 4;
  const ctx = canvas.getContext('2d');
  ctx.save();
  ctx.scale(2, 2);
  ctx.translate(1, 1);
  ctx.rotate(Math.PI / 4);
  ctx.restore();
  ctx.fill();
  ctx.drawImage(source, 1, 1, 2, 2);

  return JSON.stringify({
    surface: [
      typeof ctx.save,
      typeof ctx.restore,
      typeof ctx.scale,
      typeof ctx.translate,
      typeof ctx.rotate,
      typeof ctx.transform,
      typeof ctx.setTransform,
      typeof ctx.resetTransform,
      typeof ctx.fill,
      typeof ctx.drawImage
    ],
    pixels: Array.from(ctx.getImageData(0, 0, 4, 4).data)
  });
})()
"#,
        )
        .expect("canvas transform and drawImage surface should evaluate");

    let value: serde_json::Value =
        serde_json::from_str(&result).expect("canvas transform result should be valid json");
    assert_eq!(
        value["surface"],
        serde_json::json!([
            "function", "function", "function", "function", "function", "function", "function",
            "function", "function", "function"
        ])
    );
    assert_eq!(
        value["pixels"],
        serde_json::json!([
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 255, 0, 255, 0,
            255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
        ])
    );
}

#[test]
fn canvas_top_baseline_paints_labels_using_measured_glyph_height() {
    let mut vm = new_storage_test_vm("https://canvas-text.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const strip = new OffscreenCanvas(1, 1);
    const context = strip.getContext('2d');
    context.font = '24px sans-serif';
    const text = '60 fps';
    const metrics = context.measureText(text);
    const height = metrics.actualBoundingBoxAscent + metrics.actualBoundingBoxDescent;
    if (!Number.isFinite(height) || height < 12) return 'invalid text bounds';
    strip.width = Math.ceil(metrics.width);
    strip.height = height + 3;
    context.font = '24px sans-serif';
    context.textBaseline = 'top';
    context.textBaseline = 'invalid value';
    if (context.textBaseline !== 'top') return 'invalid baseline';
    context.fillText(text, 0, 0);
    const pixels = context.getImageData(0, 0, strip.width, strip.height).data;
    let paintedRows = 0;
    for (let y = 0; y < strip.height; y++) {
        const alpha = pixels.subarray(4 * y * strip.width, 4 * (y + 1) * strip.width);
        if (alpha.some((value, i) => i % 4 === 3 && value > 0)) paintedRows++;
    }
    strip.height += 1;
    return paintedRows > 10 && context.textBaseline === 'alphabetic' ? 'visible' : 'clipped';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "visible");
}

#[test]
fn html_canvas_draw_image_supports_nine_argument_source_cropping() {
    let mut vm = new_storage_test_vm("https://canvas-draw-image-crop.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = document.createElement('canvas');
  source.width = 2;
  source.height = 2;
  const sctx = source.getContext('2d');
  sctx.putImageData(new ImageData(new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255,
    0, 0, 255, 255,
    255, 255, 0, 255
  ]), 2, 2), 0, 0);

  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 2;
  const ctx = canvas.getContext('2d');
  ctx.drawImage(source, 1, 0, 1, 2, 0, 0, 1, 2);
  return JSON.stringify(Array.from(ctx.getImageData(0, 0, 2, 2).data));
})()
"#,
        )
        .expect("canvas drawImage crop should evaluate");

    assert_eq!(result, "[0,255,0,255,0,0,0,0,255,255,0,255,0,0,0,0]");
}

#[tokio::test]
async fn html_canvas_draw_image_reads_data_url_image_pixels() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-draw-image-data-url.test/");

    vm.eval(
        r#"
(() => {
  const canvas = document.createElement('canvas');
  canvas.width = 2;
  canvas.height = 2;
  const context = canvas.getContext('2d');
  const image = new Image();
  globalThis.__lmDataImageDraw = { canvas, context, image, result: 'pending' };
  image.onload = () => {
    context.drawImage(image, 0, 0);
    globalThis.__lmDataImageDraw.result = JSON.stringify({
      srcData: image.src.startsWith('data:image/png'),
      currentData: image.currentSrc.startsWith('data:image/png'),
      size: [image.naturalWidth, image.naturalHeight],
      first: Array.from(context.getImageData(0, 0, 1, 1).data),
      second: Array.from(context.getImageData(1, 0, 1, 1).data)
    });
  };
  image.onerror = () => {
    globalThis.__lmDataImageDraw.result = 'error';
  };
  image.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAGQAAABkCAYAAABw4pVUAAAA+UlEQVR4nO3RoRHAQBDEsOu/6YR+B2sgIO4Z3919pMwDMCRtHoAhafMADEmbB2BI2jwAQ9LmARiSNg/AkLR5AIakzQMwJG0egCFp8wAMSZsHYEjaPABD0uYBGJI2D8CQtHkAhqTNAzAkbR6AIWnzAAxJmwdgSNo8AEPS5gEYkjYPwJC0eQCGpM0DMCRtHoAhafMADEmbB2BI2jwAQ9LmARiSNg/AkLR5AIakzQMwJG0egCFp8wAMSZsHYEjaPABD0uYBGJI2D8CQtHkAhqTNAzAkbR6AIWnzAAxJmwdgSNo8AEPS5gEYkjYPwJC0eQCGpM0DMCRtHsDjB5K06yueJFXJAAAAAElFTkSuQmCC';
})()
"#,
    )
    .expect("data URL image draw setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "data URL image load should dispatch"
    );

    let result = vm
        .eval("globalThis.__lmDataImageDraw.result")
        .expect("data URL image draw result should be readable");

    assert_eq!(
        result,
        r#"{"srcData":true,"currentData":true,"size":[100,100],"first":[0,0,0,255],"second":[0,0,0,255]}"#
    );
}

#[test]
fn html_canvas_image_smoothing_controls_draw_image_filter() {
    let mut vm = new_storage_test_vm("https://canvas-image-smoothing.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const source = document.createElement('canvas');
  source.width = 2;
  source.height = 1;
  source.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray([
    255, 0, 0, 255,
    0, 255, 0, 255
  ]), 2, 1), 0, 0);

  const smoothCanvas = document.createElement('canvas');
  smoothCanvas.width = 3;
  smoothCanvas.height = 1;
  const smooth = smoothCanvas.getContext('2d');
  const defaults = [smooth.imageSmoothingEnabled, smooth.imageSmoothingQuality].join(':');
  smooth.imageSmoothingQuality = 'high';
  const high = smooth.imageSmoothingQuality;
  const invalidQuality = (() => {
    try {
      smooth.imageSmoothingQuality = 'invalid';
      return 'no-throw';
    } catch (error) {
      return error.name;
    }
  })();
  smooth.drawImage(source, 0, 0, 3, 1);
  const smoothPixels = Array.from(smooth.getImageData(0, 0, 3, 1).data);

  const nearestCanvas = document.createElement('canvas');
  nearestCanvas.width = 3;
  nearestCanvas.height = 1;
  const nearest = nearestCanvas.getContext('2d');
  nearest.imageSmoothingEnabled = 0;
  const disabled = nearest.imageSmoothingEnabled;
  nearest.drawImage(source, 0, 0, 3, 1);
  const nearestPixels = Array.from(nearest.getImageData(0, 0, 3, 1).data);

  const offscreen = new OffscreenCanvas(1, 1).getContext('2d');
  offscreen.imageSmoothingEnabled = { valueOf() { return 0; } };
  offscreen.imageSmoothingQuality = 'medium';

  return JSON.stringify({
    defaults,
    high,
    invalidQuality,
    disabled,
    smoothPixels,
    nearestPixels,
    offscreen: [offscreen.imageSmoothingEnabled, offscreen.imageSmoothingQuality].join(':')
  });
})()
"#,
        )
        .expect("canvas image smoothing controls should evaluate");

    assert_eq!(
        result,
        r#"{"defaults":"true:low","high":"high","invalidQuality":"TypeError","disabled":false,"smoothPixels":[255,0,0,255,128,128,0,255,0,255,0,255],"nearestPixels":[255,0,0,255,255,0,0,255,0,255,0,255],"offscreen":"true:medium"}"#
    );
}

#[test]
fn html_image_data_gif_exposes_intrinsic_dimensions() {
    let mut vm = new_storage_test_vm("https://image-data-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const img = new Image(4, 5);
  globalThis.__lmDataGifImage = img;
  img.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  return [
    img.complete,
    img.width,
    img.height,
    img.naturalWidth,
    img.naturalHeight
  ].join('|');
})()
"#,
        )
        .expect("data image dimensions should be readable");

    assert_eq!(result, "true|4|5|0|0");
    assert_eq!(
        vm.eval(
            "[__lmDataGifImage.complete, __lmDataGifImage.width, \
             __lmDataGifImage.height, __lmDataGifImage.naturalWidth, \
             __lmDataGifImage.naturalHeight].join('|')",
        )
        .expect("data image dimensions should settle at the task checkpoint"),
        "true|4|5|1|1"
    );
}

#[test]
fn html_image_unfetched_urls_do_not_invent_intrinsic_dimensions_from_filenames() {
    let mut vm = new_storage_test_vm(
        "https://example.test/html/semantics/embedded-content/the-img-element/page.html",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const cat = new Image();
  cat.src = 'resources/cat.jpg';

  const explicit = new Image(12, 13);
  explicit.src = 'resources/cat.jpg';

  const green = new Image();
  green.src = '/images/green.png';

  const srcset = new Image();
  srcset.srcset = '/images/green-256x256.png 1x';

  const broken = new Image();
  broken.src = 'non-existent.jpg';

  return [
    [cat.width, cat.height, cat.naturalWidth, cat.naturalHeight].join('x'),
    [explicit.width, explicit.height, explicit.naturalWidth, explicit.naturalHeight].join('x'),
    [green.naturalWidth, green.naturalHeight].join('x'),
    [srcset.naturalWidth, srcset.naturalHeight].join('x'),
    [broken.naturalWidth, broken.naturalHeight].join('x')
  ].join('|');
})()
"#,
        )
        .expect("unfetched image dimensions should be readable");

    assert_eq!(result, "0x0x0x0|12x13x0x0|0x0|0x0|0x0");
}

#[test]
fn html_image_data_svg_exposes_intrinsic_dimensions() {
    let mut vm = new_storage_test_vm("https://image-data-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sources = [
    ['width="500" height="400"', 1],
    ['width="400" viewBox="0 0 800 600"', 1],
    ['', 1],
    ['viewBox="0 0 96 12"', 1],
    ['width="500" height="400"', 2],
    ['width="400" viewBox="0 0 800 600"', 2],
    ['width="400"', 2],
    ['height="400"', 2],
    ['', 2],
    ['viewBox="0 0 96 12"', 2],
  ];
  const images = sources.map(([attributes, density]) => {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" ${attributes}/>`;
    const url = 'data:image/svg+xml,' + encodeURIComponent(svg);
    const image = new Image();
    if (density === 1) image.src = url;
    else image.srcset = `${url} ${density}x`;
    return image;
  });

  globalThis.__lmDataSvgImages = images;
  return images.map(img => [img.naturalWidth, img.naturalHeight].join('x')).join('|');
})()
"#,
        )
        .expect("data SVG image dimensions should be readable");

    assert_eq!(result, "0x0|0x0|0x0|0x0|0x0|0x0|0x0|0x0|0x0|0x0");

    let result = vm
        .eval(
            r#"
__lmDataSvgImages.map(img => [img.naturalWidth, img.naturalHeight].join('x')).join('|')
"#,
        )
        .expect("data SVG dimensions should settle at the task checkpoint");

    // Blink resolves an external SVG with neither dimensions nor a viewBox
    // against the replaced-element default object size.
    // Its DOM natural dimensions remain integers even when layout retains the
    // precise fractional concrete object size for aspect-ratio calculations.
    assert_eq!(
        result,
        "500x400|400x300|300x150|300x38|250x200|200x150|200x150|300x200|300x150|300x38"
    );
}

#[test]
fn html_legacy_factory_constructors_use_element_interface_prototypes() {
    let mut vm = new_storage_test_vm("https://legacy-factory-constructor.test/");

    let result = vm
        .eval(
            r#"
(() => {
  function check(label, ctor, iface, instance) {
    const descriptor = Object.getOwnPropertyDescriptor(ctor, 'prototype');
    return [
      label,
      ctor.name,
      ctor.length,
      Object.getPrototypeOf(ctor) === Function.prototype,
      ctor.prototype === iface.prototype,
      Object.getPrototypeOf(instance) === iface.prototype,
      descriptor.configurable,
      descriptor.enumerable,
      descriptor.writable,
      instance.localName,
      instance.namespaceURI
    ].join(':');
  }
  return [
    check('Audio', Audio, HTMLAudioElement, new Audio()),
    check('Image', Image, HTMLImageElement, new Image()),
    check('Option', Option, HTMLOptionElement, new Option())
  ].join('|');
})()
"#,
        )
        .expect("legacy factory constructor shapes should evaluate");

    assert_eq!(
        result,
        concat!(
            "Audio:Audio:0:true:true:true:false:false:false:audio:http://www.w3.org/1999/xhtml|",
            "Image:Image:0:true:true:true:false:false:false:img:http://www.w3.org/1999/xhtml|",
            "Option:Option:0:true:true:true:false:false:false:option:http://www.w3.org/1999/xhtml"
        )
    );
}

#[test]
fn html_legacy_factory_constructors_honor_new_target_prototypes() {
    let mut vm = new_storage_test_vm("https://legacy-factory-new-target.test/");

    let result = vm
        .eval(
            r#"
(() => {
  function check(ctor, iface, localName, args) {
    const Derived = class extends ctor {};
    const instance = Reflect.construct(ctor, args, Derived);
    return [
      Object.getPrototypeOf(instance) === Derived.prototype,
      instance instanceof Derived,
      instance instanceof iface,
      instance.localName === localName
    ].join(':');
  }

  function fallback(ctor, iface, localName) {
    function BadNewTarget() {}
    BadNewTarget.prototype = 1;
    const instance = Reflect.construct(ctor, [], BadNewTarget);
    return [
      Object.getPrototypeOf(instance) === Object.prototype,
      instance instanceof iface,
      Object.getOwnPropertyDescriptor(Element.prototype, 'localName').get.call(instance) === localName
    ].join(':');
  }

  let prototypeGets = 0;
  const proxyPrototype = Object.create(HTMLImageElement.prototype);
  const ProxyNewTarget = new Proxy(function() {}, {
    get(target, property, receiver) {
      if (property === 'prototype') {
        prototypeGets++;
        return proxyPrototype;
      }
      return Reflect.get(target, property, receiver);
    }
  });
  const proxyImage = Reflect.construct(Image, [], ProxyNewTarget);

  return [
    check(Audio, HTMLAudioElement, 'audio', ['clip.mp3']),
    check(Image, HTMLImageElement, 'img', [4, 5]),
    check(Option, HTMLOptionElement, 'option', ['label', 'value']),
    fallback(Audio, HTMLAudioElement, 'audio'),
    fallback(Image, HTMLImageElement, 'img'),
    fallback(Option, HTMLOptionElement, 'option'),
    prototypeGets,
    Object.getPrototypeOf(proxyImage) === proxyPrototype
  ].join('|');
})()
"#,
        )
        .expect("legacy factory NewTarget prototype probe should evaluate");

    assert_eq!(
        result,
        concat!(
            "true:true:true:true|true:true:true:true|true:true:true:true|",
            "true:false:true|true:false:true|true:false:true|1|true"
        )
    );
}

#[tokio::test]
async fn html_image_load_runs_on_its_dom_task_not_window_load_dispatch() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-load-order.test/");
    // The test observes live geometry across the image's DOM task.
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);

    let before_load = vm
        .eval(
            r#"
(() => {
  const img = document.createElement('img');
  img.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  (document.body || document.documentElement || document).appendChild(img);
  img.onload = () => {
    globalThis.__lmImageLoadOrder = [
      img.width,
      img.height,
      img.naturalWidth,
      img.naturalHeight
    ].join('x');
  };
  return [
    img.width,
    img.height,
    img.naturalWidth,
    img.naturalHeight,
    globalThis.__lmImageLoadOrder || 'pending'
  ].join('|');
})()
"#,
        )
        .expect("image setup should evaluate");

    assert_eq!(before_load, "0|0|0|0|pending");

    vm.dispatch_window_load_event()
        .expect("window load should not dispatch pending image loads");
    assert_eq!(
        vm.eval("globalThis.__lmImageLoadOrder || 'pending'")
            .expect("pre-image-task state should be readable"),
        "pending"
    );
    run_one_canvas_image_load_event_task(&mut vm, &loader).await;

    let after_load = vm
        .eval("globalThis.__lmImageLoadOrder")
        .expect("image load handler result should be readable");

    assert_eq!(after_load, "1x1x1x1");
}

#[tokio::test]
async fn html_image_load_records_resource_performance_entry() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-resource-timing.test/base/page.html");

    vm.eval(
        r#"
(() => {
  globalThis.__lmImageResourceTiming = 'pending';
  const img = document.createElement('img');
  img.src = 'hero.png';
  new PerformanceObserver(list => {
    const entries = list.getEntriesByName(img.src);
    if (entries.length) {
      const entry = entries[0];
      globalThis.__lmImageResourceTiming = [
        entry.name,
        entry.entryType,
        entry.initiatorType,
        entry.domainLookupStart === entry.domainLookupEnd,
        entry.domainLookupStart === entry.connectStart,
        entry.domainLookupStart === entry.connectEnd
      ].join('|');
    }
  }).observe({type: 'resource'});
  (document.body || document.documentElement || document).appendChild(img);
})()
"#,
    )
    .expect("image resource timing setup should evaluate");

    run_one_canvas_image_load_event_task(&mut vm, &loader).await;
    assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);

    let result = vm
        .eval("globalThis.__lmImageResourceTiming")
        .expect("image resource timing result should be readable");

    assert_eq!(
        result,
        "https://image-resource-timing.test/base/hero.png|resource|img|true|true|true"
    );
}

#[tokio::test]
async fn html_image_load_does_not_reach_window_capture_listener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-load-window-path.test/");

    vm.eval(
        r#"
(() => {
  globalThis.__lmLoadPath = [];
  const body = document.body || document.documentElement || document;
  const img = document.createElement('img');
  img.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
  body.appendChild(img);

  window.addEventListener('load', event => {
    __lmLoadPath.push(`window:${event.target === document ? 'document' : event.target.tagName}:${event.eventPhase}`);
  }, true);
  document.addEventListener('load', event => {
    __lmLoadPath.push(`document:${event.target === img ? 'img' : event.target.nodeName}:${event.eventPhase}`);
  }, true);
  body.addEventListener('load', event => {
    __lmLoadPath.push(`body:${event.target === img ? 'img' : event.target.nodeName}:${event.eventPhase}`);
  }, true);
  img.addEventListener('load', event => {
    __lmLoadPath.push(`img:${event.eventPhase}`);
  });
  return 'ready';
})()
"#,
    )
    .expect("image load path setup should evaluate");

    run_one_canvas_image_load_event_task(&mut vm, &loader).await;
    vm.dispatch_window_load_event()
        .expect("window load should remain a separate lifecycle action");

    let events = vm
        .eval("globalThis.__lmLoadPath.join('|')")
        .expect("load path should be readable");

    assert_eq!(events, "document:img:1|body:img:1|img:2|window:document:2");
}

#[tokio::test]
async fn html_image_complete_tracks_pending_src_and_srcset_loads() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-complete.test/");

    let before_load = vm
        .eval(
            r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const srcImg = document.createElement('img');
  const srcsetImg = document.createElement('img');
  const emptyImg = document.createElement('img');
  const removedImg = document.createElement('img');
  (document.body || document.documentElement || document).append(srcImg, srcsetImg, emptyImg, removedImg);

  srcImg.src = '/images/green-256x256.png';
  srcsetImg.srcset = '/images/green-256x256.png 1x';
  emptyImg.setAttribute('src', '');
  removedImg.src = '/images/green-256x256.png';
  const removedBefore = removedImg.complete;
  removedImg.removeAttribute('src');

  return [
    srcImg.complete,
    srcsetImg.complete,
    emptyImg.complete,
    removedBefore,
    removedImg.complete
  ].join('|');
})()
"#,
        )
        .expect("image complete setup should evaluate");

    assert_eq!(before_load, "false|false|true|false|true");

    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        3,
        "src, srcset, and empty-src work must settle queued tasks; the retired source is cancelled before its update microtask can manufacture one"
    );

    let after_load = vm
        .eval(
            r#"
(() => {
  const [srcImg, srcsetImg] = document.querySelectorAll('img');
  return [srcImg.complete, srcsetImg.complete].join('|');
})()
"#,
        )
        .expect("image complete post-load state should evaluate");

    assert_eq!(after_load, "true|true");
}

#[test]
fn image_complete_ignores_foreign_source_candidates() {
    let mut vm = new_parsed_test_vm(
        "https://image-source-attributes.test/",
        "<!doctype html><body>",
    );
    let result = vm.eval(r#"
        (() => {
          for (const name of ['src', 'srcset']) {
            const image = document.createElement('img');
            image.setAttributeNS('urn:other', name, 'ignored.png');
            if (!image.complete || image.currentSrc !== '' || image.src !== '' || image.srcset !== '') return false;
            image.setAttributeNS(null, name, 'pending.png');
            if (image.complete) return false;
            image.removeAttributeNS(null, name);
            if (!image.complete) return false;
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn html_image_complete_uses_shared_data_url_image_mime_classification() {
    let mut vm = new_storage_test_vm("https://image-data-url-complete.test/");

    let complete = vm
        .eval(
            r#"
(() => {
  const upper = new Image();
  upper.src = 'data:Image/PNG;base64,AA==';
  const parameterized = new Image();
  parameterized.src = 'data:image/svg+xml;charset=utf-8,<svg xmlns="http://www.w3.org/2000/svg"/>';
  const nonImage = new Image();
  nonImage.src = 'data:text/plain,not-an-image';
  return [upper.complete, parameterized.complete, nonImage.complete].join('|');
})()
"#,
        )
        .expect("data URL image complete state should evaluate");

    assert_eq!(complete, "true|true|false");
}

#[tokio::test]
async fn html_image_source_mutations_queue_coalesced_async_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-complete.test/page.html");

    let before = vm
        .eval(
            r#"
(() => {
  const img = new Image();
  const srcset = new Image();
  const broken = new Image();
  globalThis.__lmImageEvents = { img, srcset, broken, loadHits: 0, srcsetHits: 0, errorHits: 0 };
  img.onload = () => { globalThis.__lmImageEvents.loadHits += 1; };
  srcset.onload = () => {
    globalThis.__lmImageEvents.srcsetCompleteInHandler = srcset.complete;
    srcset.removeAttribute('srcset');
    globalThis.__lmImageEvents.srcsetCompleteAfterRemoval = srcset.complete;
    globalThis.__lmImageEvents.srcsetHits += 1;
  };
  broken.onerror = () => { globalThis.__lmImageEvents.errorHits += 1; };
  img.src = 'first.jpg';
  img.src = '3.jpg?nocache=1';
  srcset.srcset = '3.jpg?nocache=srcset 1x';
  broken.src = 'data:text/plain,not-an-image';
  return [
    img.complete,
    img.currentSrc,
    srcset.complete,
    broken.complete,
    globalThis.__lmImageEvents.loadHits,
    globalThis.__lmImageEvents.srcsetHits,
    globalThis.__lmImageEvents.errorHits
  ].join('|');
})()
"#,
        )
        .expect("image mutation setup should evaluate");

    assert_eq!(before, "false||false|false|0|0|0");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "queued image events should drain"
    );

    let after = vm
        .eval(
            r#"
(() => {
  const { img, srcset, broken, loadHits, srcsetHits, errorHits } = globalThis.__lmImageEvents;
  return [
    img.complete,
    new URL(img.currentSrc).pathname,
    srcset.complete,
    globalThis.__lmImageEvents.srcsetCompleteInHandler,
    globalThis.__lmImageEvents.srcsetCompleteAfterRemoval,
    broken.complete,
    loadHits,
    srcsetHits,
    errorHits
  ].join('|');
})()
"#,
        )
        .expect("queued image event state should be readable");

    assert_eq!(after, "true|/3.jpg|true|true|true|true|1|1|1");
}

#[tokio::test]
async fn html_image_load_honors_img_src_with_unknown_csp_directives() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-csp.test/page.html");
    vm.set_response_content_security_policies(&["img-src 'none'; aaa;".to_owned()]);
    vm.set_response_content_security_report_only_policies(&["img-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  globalThis.__lmImageCspEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmImageCspEvents.push(`csp:${event.disposition}:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const image = new Image();
  image.onload = () => __lmImageCspEvents.push('load');
  image.onerror = () => __lmImageCspEvents.push('error');
  image.src = 'asset.png';
  (document.body || document.documentElement || document).appendChild(image);
})()
"#,
    )
    .expect("image CSP setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "image CSP event should drain"
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        2
    );
    assert_eq!(
        vm.eval("__lmImageCspEvents.slice().sort().join('|')")
            .expect("image CSP events should evaluate"),
        "csp:enforce:img-src:https://image-csp.test/asset.png|csp:report:img-src:https://image-csp.test/asset.png|error"
    );
}

#[tokio::test]
async fn html_image_report_only_csp_reports_without_blocking_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-csp-report-only.test/page.html");
    vm.set_response_content_security_report_only_policies(&["img-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  globalThis.__lmImageReportOnlyEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmImageReportOnlyEvents.push(`csp:${event.disposition}:${event.effectiveDirective}`);
  });
  const image = new Image();
  image.onload = () => __lmImageReportOnlyEvents.push('load');
  image.onerror = () => __lmImageReportOnlyEvents.push('error');
  image.src = 'asset.png';
  (document.body || document.documentElement || document).appendChild(image);
})()
"#,
    )
    .expect("image report-only CSP setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "image report-only CSP event should drain"
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert_eq!(
        vm.eval("__lmImageReportOnlyEvents.slice().sort().join('|')")
            .expect("image report-only CSP events should evaluate"),
        "csp:report:img-src|load"
    );
}

const IMAGE_CSP_CROSS_REALM_PROBE: &str = r#"
(() => {
  const root = top;
  const frame = root.__imageCspFrame;
  const events = root.__imageCspEvents;
  root.document.addEventListener('securitypolicyviolation', event => {
    events.push(`parent-csp:${event.disposition}:${event.effectiveDirective}`);
  });
  frame.contentWindow.addEventListener('securitypolicyviolation', event => {
    events.push(`child-csp:${event.disposition}:${event.effectiveDirective}`);
  });
  for (const [label, owner] of [['child', frame.contentDocument], ['parent', root.document]]) {
    const image = owner.createElement('img');
    image.onload = () => { events.push(`${label}:load`); ++root.__imageCspTerminalCount; };
    image.onerror = () => { events.push(`${label}:error`); ++root.__imageCspTerminalCount; };
    image.src = root.__imageCspSource ?? '/asset.png';
    owner.body.appendChild(image);
    if (root.__imageCspProbeDecode) {
      image.decode().then(
        () => events.push(`${label}:decode:resolve`),
        error => events.push(`${label}:decode:${error.name}`)
      );
    }
  }
})()
"#;

#[tokio::test]
async fn html_image_csp_uses_owner_document_across_realms() {
    for from_child in [false, true] {
        for bypass in [false, true] {
            let loader =
                ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
            let mut vm = new_storage_page_task_executor_test_vm_with_loader(
                "https://image-csp-owner.test/page.html",
                &loader,
            );
            vm.set_bypass_content_security_policy(bypass);
            vm.eval(
                r#"
globalThis.__imageCspEvents = [];
globalThis.__imageCspTerminalCount = 0;
globalThis.__imageCspFrameLoaded = false;
globalThis.__imageCspFrame = document.createElement('iframe');
__imageCspFrame.onload = () => { __imageCspFrameLoaded = true; };
__imageCspFrame.srcdoc = '<!doctype html><meta http-equiv="Content-Security-Policy" content="img-src \'none\'"><body>';
document.body.appendChild(__imageCspFrame);
"#,
            )
            .expect("image CSP child fixture should evaluate");
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(__imageCspFrameLoaded)",
                "true",
                "the child policy must be committed before selecting image requests",
            )
            .await;
            let source = if from_child {
                format!("__imageCspFrame.contentWindow.eval({IMAGE_CSP_CROSS_REALM_PROBE:?})")
            } else {
                IMAGE_CSP_CROSS_REALM_PROBE.to_owned()
            };
            vm.eval(&source)
                .expect("cross-realm image probe should evaluate");
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(__imageCspTerminalCount)",
                "2",
                "both owner-bound image requests must finish",
            )
            .await;
            vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
                .await
                .expect("image CSP reports should drain");
            drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
            assert_eq!(
                vm.eval("__imageCspEvents.slice().sort().join('|')")
                    .expect("cross-realm image results should evaluate"),
                if bypass {
                    "child:load|parent:load"
                } else {
                    "child-csp:enforce:img-src|child:error|parent:load"
                },
                "image ownership must select both policy and report recipient; from_child={from_child}, bypass={bypass}"
            );
        }
    }
}

#[tokio::test]
async fn html_image_csp_rechecks_shared_ready_resource_before_reuse() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-csp-cache.test/page.html",
        &loader,
    );
    vm.eval(
        r#"
globalThis.__imageCspEvents = [];
globalThis.__imageCspTerminalCount = 0;
globalThis.__imageCspFrameLoaded = false;
globalThis.__imageCspSource = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
globalThis.__imageCspWarmLoaded = false;
globalThis.__imageCspWarm = new Image();
__imageCspWarm.onload = () => { __imageCspWarmLoaded = true; };
__imageCspWarm.src = __imageCspSource;
document.body.appendChild(__imageCspWarm);
globalThis.__imageCspFrame = document.createElement('iframe');
__imageCspFrame.onload = () => { __imageCspFrameLoaded = true; };
__imageCspFrame.srcdoc = '<!doctype html><meta http-equiv="Content-Security-Policy" content="img-src \'none\'"><body>';
document.body.appendChild(__imageCspFrame);
"#,
    )
    .expect("shared image cache fixture should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspWarmLoaded && __imageCspFrameLoaded)",
        "true",
        "the ready image and child policy must exist before cache reuse",
    )
    .await;
    assert_eq!(
        vm.eval("String(__imageCspWarm.naturalWidth)")
            .expect("the cache must contain a real available image"),
        "1"
    );
    vm.eval(
        r#"
globalThis.__imageCspProbeDecode = true;
const meta = document.createElement('meta');
meta.httpEquiv = 'Content-Security-Policy';
meta.content = "img-src 'none'";
document.head.appendChild(meta);
"#,
    )
    .expect("a later main-document policy should apply to new requests");
    vm.eval(IMAGE_CSP_CROSS_REALM_PROBE)
        .expect("both documents should attempt the cached URL");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspTerminalCount)",
        "2",
        "blocked cache reuse must settle both image requests",
    )
    .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("cached image policy reports should drain");
    drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("__imageCspEvents.slice().sort().join('|')")
            .expect("cached image policy results should evaluate"),
        "child-csp:enforce:img-src|child:decode:EncodingError|child:error|parent-csp:enforce:img-src|parent:decode:EncodingError|parent:error"
    );
    assert_eq!(
        vm.eval("String(__imageCspWarm.naturalWidth)")
            .expect("the previously loaded resource should remain available"),
        "1"
    );
}

#[tokio::test]
async fn html_image_csp_report_only_uses_child_owner_without_blocking() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-csp-child-report.test/page.html",
        &loader,
    );
    vm.set_response_content_security_report_only_policies(&["img-src 'none'".to_owned()]);
    vm.eval(
        r#"
globalThis.__imageCspEvents = [];
globalThis.__imageCspFrameLoaded = false;
globalThis.__imageCspFrame = document.createElement('iframe');
__imageCspFrame.onload = () => { __imageCspFrameLoaded = true; };
__imageCspFrame.srcdoc = '<!doctype html><body>';
document.body.appendChild(__imageCspFrame);
"#,
    )
    .expect("report-only child fixture should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspFrameLoaded)",
        "true",
        "the child must inherit the report-only policy before loading an image",
    )
    .await;
    vm.eval(
        r#"
document.addEventListener('securitypolicyviolation', () => __imageCspEvents.push('parent-csp'));
__imageCspFrame.contentWindow.addEventListener('securitypolicyviolation', event => {
  __imageCspEvents.push(`child-csp:${event.disposition}:${event.effectiveDirective}`);
});
const image = __imageCspFrame.contentDocument.createElement('img');
image.onload = () => __imageCspEvents.push('load');
image.onerror = () => __imageCspEvents.push('error');
image.src = '/asset.png';
__imageCspFrame.contentDocument.body.appendChild(image);
"#,
    )
    .expect("report-only child image probe should evaluate");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspEvents.includes('load'))",
        "true",
        "report-only CSP must not block the child image",
    )
    .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("child report-only image reports should drain");
    drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("__imageCspEvents.slice().sort().join('|')")
            .expect("child report-only image results should evaluate"),
        "child-csp:report:img-src|load",
        "the initiating parent realm must not receive the child's violation"
    );
}

#[tokio::test]
async fn html_image_csp_does_not_apply_parent_policy_to_navigated_child() {
    let (child_url, request_rx, release_tx, server) =
        spawn_gated_image_csp_child_document_server().await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &child_url.replace("/child.html", "/page.html"),
        &loader,
    );
    vm.set_response_content_security_policies(&["img-src 'none'".to_owned()]);
    vm.eval(&format!(
        r#"
globalThis.__imageCspEvents = [];
globalThis.__imageCspTerminalCount = 0;
globalThis.__imageCspFrameLoaded = false;
globalThis.__imageCspFrame = document.createElement('iframe');
__imageCspFrame.onload = () => {{ __imageCspFrameLoaded = true; }};
__imageCspFrame.src = {child_url:?};
document.body.appendChild(__imageCspFrame);
"#,
    ))
    .expect("navigated child image CSP fixture should evaluate");
    run_page_realm_prerequisite_then_expected_child_frame_semantic_turn(
        &mut vm,
        &loader,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "the child navigation must start its response request",
    )
    .await;
    let request = tokio::time::timeout(std::time::Duration::from_secs(2), request_rx)
        .await
        .expect("child response request should arrive")
        .expect("child response server should observe the request");
    assert!(request.starts_with("GET /child.html "));
    release_tx.send(()).expect("release child response");
    server.await.expect("child response server should finish");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspFrameLoaded)",
        "true",
        "the HTTP child must commit its own policy container",
    )
    .await;
    vm.eval(&format!(
        "__imageCspFrame.contentWindow.eval({IMAGE_CSP_CROSS_REALM_PROBE:?})"
    ))
    .expect("the child should be able to change both documents' images");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(__imageCspTerminalCount)",
        "2",
        "both documents' image requests must finish",
    )
    .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("parent image CSP reports should drain");
    drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("__imageCspEvents.slice().sort().join('|')")
            .expect("navigated child image results should evaluate"),
        "child:load|parent-csp:enforce:img-src|parent:error"
    );
}

#[tokio::test]
async fn html_image_invalid_base_url_fails_before_csp_check() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-csp-fallback.test/path/page.html");
    vm.set_response_content_security_policies(&["img-src 'none'".to_owned()]);

    vm.eval(
        r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const base = document.createElement('base');
  base.href = 'about:blank';
  root.prepend(base);

  globalThis.__lmImageFallbackCspEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmImageFallbackCspEvents.push(`csp:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const image = new Image();
  image.onload = () => __lmImageFallbackCspEvents.push('load');
  image.onerror = () => __lmImageFallbackCspEvents.push('error');
  image.src = 'asset.png';
  root.appendChild(image);
})()
"#,
    )
    .expect("image fallback CSP setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "image fallback event should drain"
    );
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        0,
        "an invalid base URL must fail before CSP queues a violation task"
    );
    assert_eq!(
        vm.eval("__lmImageFallbackCspEvents.slice().sort().join('|')")
            .expect("image fallback CSP events should evaluate"),
        "error"
    );
}

#[tokio::test]
async fn html_image_invalid_request_url_fails_before_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-invalid-url.test/page.html");

    vm.eval(
        r#"
(() => {
  globalThis.__lmImageInvalidUrlEvents = [];
  const image = new Image();
  image.onload = () => __lmImageInvalidUrlEvents.push('load');
  image.onerror = () => __lmImageInvalidUrlEvents.push('error');
  image.src = 'http://[';
  (document.body || document.documentElement || document).appendChild(image);
})()
"#,
    )
    .expect("invalid image URL setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "invalid image URL event should drain"
    );
    assert_eq!(
        vm.eval("__lmImageInvalidUrlEvents.join('|')")
            .expect("invalid image URL events should evaluate"),
        "error"
    );
}

#[tokio::test]
async fn parser_image_load_honors_meta_img_src_csp() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://parser-image-csp.test/page.html",
        r#"<!doctype html>
<meta http-equiv="Content-Security-Policy" content="img-src 'none'">
<img id="target" src="asset.png">"#,
        &loader,
    );
    vm.eval(
        r#"
(() => {
  globalThis.__lmParserImageCspEvents = [];
  document.addEventListener('securitypolicyviolation', event => {
    __lmParserImageCspEvents.push(`csp:${event.effectiveDirective}:${event.blockedURI}`);
  });
  const image = document.getElementById('target');
  image.onload = () => __lmParserImageCspEvents.push('load');
  image.onerror = () => __lmParserImageCspEvents.push('error');
})()
"#,
    )
    .expect("parser image CSP handlers should install");

    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should register the parser image");
    vm.perform_script_task_checkpoint(None)
        .expect("parser task-end checkpoint should select the image request");
    run_one_canvas_image_load_event_task(&mut vm, &loader).await;
    assert_eq!(
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await,
        1
    );
    assert_eq!(
        vm.eval("__lmParserImageCspEvents.slice().sort().join('|')")
            .expect("parser image CSP events should evaluate"),
        "csp:img-src:https://parser-image-csp.test/asset.png|error"
    );
}

#[tokio::test]
async fn html_image_adoption_reselects_detached_subtree_sources() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-adoption.test/page.html");

    let before = vm
        .eval(
            r#"
(() => {
  const parsed = new DOMParser().parseFromString(`
    <img id="direct" src="/images/green-1x1.png">
    <picture id="picture">
      <source srcset="/images/green-1x1.png">
      <img id="picture-image" src="/images/green-2x2.png">
    </picture>
  `, 'text/html');
  const direct = parsed.getElementById('direct');
  const picture = parsed.getElementById('picture');
  const pictureImage = parsed.getElementById('picture-image');
  globalThis.__lmAdoptedImageEvents = [];
  direct.addEventListener('load', () => {
    __lmAdoptedImageEvents.push(`direct:${new URL(direct.currentSrc).pathname}`);
  });
  pictureImage.addEventListener('load', () => {
    __lmAdoptedImageEvents.push(`picture:${new URL(pictureImage.currentSrc).pathname}`);
  });
  document.adoptNode(direct);
  document.adoptNode(picture);
  return [
    direct.ownerDocument === document,
    pictureImage.ownerDocument === document,
    direct.parentNode === null,
    picture.parentNode === null,
    pictureImage.parentNode === picture,
    __lmAdoptedImageEvents.length
  ].join('|');
})()
"#,
        )
        .expect("image adoption setup should evaluate");

    assert_eq!(before, "true|true|true|true|true|0");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "adopted image events should drain"
    );

    let after = vm
        .eval("globalThis.__lmAdoptedImageEvents.sort().join('|')")
        .expect("adopted image events should be readable");

    assert_eq!(
        after,
        "direct:/images/green-1x1.png|picture:/images/green-1x1.png"
    );
}

#[tokio::test]
async fn html_picture_relevant_tree_mutations_reload_images() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://picture-relevant-mutations.test/page.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  globalThis.__lmPictureFirstLoads = 0;
  globalThis.__lmPictureSecondLoads = 0;

  const firstPicture = document.createElement('picture');
  const firstSource = document.createElement('source');
  const firstImage = document.createElement('img');
  firstSource.srcset = '/images/green.png';
  firstImage.src = '/images/red.png';
  firstImage.onload = () => { globalThis.__lmPictureFirstLoads += 1; };
  firstPicture.append(firstSource, firstImage);

  const secondPicture = document.createElement('picture');
  const secondSource = document.createElement('source');
  const secondImage = document.createElement('img');
  secondSource.srcset = '/images/green.png';
  secondImage.src = '/images/red.png';
  secondImage.onload = () => { globalThis.__lmPictureSecondLoads += 1; };
  secondPicture.appendChild(secondSource);

  document.body.append(firstPicture, secondPicture, secondImage);
})()
"#,
    )
    .expect("picture relevant mutation setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "initial image events should drain"
    );

    let initially_loaded = vm
        .eval("[globalThis.__lmPictureFirstLoads, globalThis.__lmPictureSecondLoads].join('|')")
        .expect("initial picture load counts should be readable");
    assert_eq!(initially_loaded, "1|1");

    vm.eval(
        r#"
(() => {
  document.body.moveBefore(document.querySelector('source'), null);
  document.querySelectorAll('picture')[1].moveBefore(
    document.querySelectorAll('img')[1],
    null
  );
})()
"#,
    )
    .expect("picture relevant mutations should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "relevant mutation image events should drain"
    );

    let reloaded = vm
        .eval("[globalThis.__lmPictureFirstLoads, globalThis.__lmPictureSecondLoads].join('|')")
        .expect("reloaded picture load counts should be readable");
    assert_eq!(reloaded, "2|2");
}

#[tokio::test]
async fn html_image_available_resource_makes_complete_synchronous_after_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-cache.test/page.html");

    vm.eval(
        r#"
(() => {
  const preload = new Image();
  globalThis.__lmImageCache = { preload, events: [] };
  preload.onload = () => {
    const cached = new Image();
    globalThis.__lmImageCache.cached = cached;
    cached.onload = () => { globalThis.__lmImageCache.events.push('cached-load'); };
    cached.src = preload.src;
    globalThis.__lmImageCache.completeImmediately = cached.complete;
    globalThis.__lmImageCache.currentSrcImmediately = cached.currentSrc;
  };
  preload.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
})()
"#,
    )
    .expect("image cache setup should evaluate");

    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        2,
        "the preload handler should append one cached-image task to the same FIFO"
    );

    let after_preload = vm
        .eval(
            r#"
(() => [
  globalThis.__lmImageCache.completeImmediately,
  globalThis.__lmImageCache.currentSrcImmediately === globalThis.__lmImageCache.preload.src,
  globalThis.__lmImageCache.events.join(',')
].join('|'))()
"#,
        )
        .expect("image cache state should be readable");

    assert_eq!(after_preload, "true|true|cached-load");

    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        0,
        "the initial family drain should already consume the cached-image tail task"
    );

    let after_cached_event = vm
        .eval("globalThis.__lmImageCache.events.join(',')")
        .expect("cached image load event should be readable");

    assert_eq!(after_cached_event, "cached-load");
}

#[tokio::test]
async fn html_image_decode_uses_owned_resource_state_and_tracks_source_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-decode.test/page.html");

    vm.eval(
        r#"
(() => {
  const outcome = (promise) => promise.then(
    (value) => `resolve:${String(value)}`,
    (error) => `reject:${error && error.name}:${error instanceof DOMException}`
  );
  const imageDecodeSlotNames = [
    "__lmImageDecodeHandle",
    "__lmImageDecodeId",
    "__lmImageDecodeSource",
    "__lmImageDecodePictureParent",
    "__lmImageDecodeCacheHit"
  ];
  const imageDecodeOwnNames = object => Object.getOwnPropertyNames(object)
    .filter(name => name.startsWith("__lmImageDecode"))
    .sort()
    .join(",");
  const spoofImageDecodeSlots = image => {
    for (const name of imageDecodeSlotNames) {
      const value = name.endsWith("Source")
        ? "/non/existent/spoof.png"
        : name.endsWith("PictureParent") || name.endsWith("CacheHit")
          ? true
          : 999n;
      HTMLImageElement.prototype[name] = value;
      image[name] = value;
    }
  };

  const png = new Image();
  png.src = "/images/green.png";

  const data = new Image();
  data.src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAACXBIWXMAAAsTAAALEwEAmpwYAAAAB3RJTUUH4QUSEioKsyAgywAAABl0RVh0Q29tbWVudABDcmVhdGVkIHdpdGggR0lNUFeBDhcAAAAWSURBVAjXY9y3bx8DAwPL58+fGRgYACktBRltLfebAAAAAElFTkSuQmCC";

  const svg = new Image();
  svg.src = "/images/green.svg";

  const srcset = new Image();
  srcset.srcset = "/images/green.png 100w";

  const wptResizeObserverPng = new Image();
  wptResizeObserverPng.src = "/resize-observer/resources/image.png";

  const missing = new Image();

  const bad = new Image();
  bad.src = "/non/existent/path.png";

  const corrupt = new Image();
  corrupt.src = "data:image/png;base64,iVBO00PDR0BADBEEF00KGg";

  const changed = new Image();
  changed.src = "/images/green.png?decode-change";

  const inactiveDoc = document.implementation.createHTMLDocument();
  const inactive = inactiveDoc.createElement("img");
  inactive.src = "/images/green.png";

  const adoptedInactive = inactiveDoc.createElement("img");
  adoptedInactive.src = "/images/green.png";
  (document.body || document.documentElement || document).appendChild(adoptedInactive);

  const picture = document.createElement("picture");
  const source = document.createElement("source");
  const pictureImg = document.createElement("img");
  source.srcset = "/images/green.png";
  picture.append(source, pictureImg);

  const quick = new Image();
  quick.src = "/images/green.png?quick-picture";
  const initialOwnNames = imageDecodeOwnNames(png);
  for (const image of [
    png,
    data,
    svg,
    srcset,
    wptResizeObserverPng,
    missing,
    bad,
    corrupt,
    changed,
    inactive,
    adoptedInactive,
    pictureImg,
    quick
  ]) {
    spoofImageDecodeSlots(image);
  }
  const spoofedOwnNames = imageDecodeOwnNames(png);

  const firstChanged = changed.decode();
  changed.src = "/images/blue.png?decode-change";

  const quickPromise = quick.decode();
  document.createElement("picture").appendChild(quick);

  globalThis.__lmImageDecode = { initialOwnNames, spoofedOwnNames, values: [] };
  Promise.all([
    outcome(png.decode()),
    outcome(data.decode()),
    outcome(svg.decode()),
    outcome(srcset.decode()),
    outcome(wptResizeObserverPng.decode()),
    outcome(missing.decode()),
    outcome(bad.decode()),
    outcome(corrupt.decode()),
    outcome(firstChanged),
    outcome(changed.decode()),
    outcome(inactive.decode()),
    outcome(adoptedInactive.decode()),
    outcome(pictureImg.decode()),
    outcome(quickPromise)
  ]).then(values => {
    globalThis.__lmImageDecode.values = values;
  });
})()
"#,
    )
    .expect("image decode setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "image decode DOM-manipulation tasks should run"
    );

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__lmImageDecode.values.length",
        "14",
        "all image decode promises",
    )
    .await;
    let result = vm
        .eval("JSON.stringify(globalThis.__lmImageDecode)")
        .expect("image decode outcomes should be readable");

    assert_eq!(
        result,
        r#"{"initialOwnNames":"","spoofedOwnNames":"__lmImageDecodeCacheHit,__lmImageDecodeHandle,__lmImageDecodeId,__lmImageDecodePictureParent,__lmImageDecodeSource","values":["reject:EncodingError:true","resolve:undefined","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true","reject:EncodingError:true"]}"#,
        "decode() must consult owned resource state: the real data PNG is ready, while disabled-fetch URL guesses and spoofed JS slots cannot manufacture decoded resources"
    );
}

#[tokio::test]
async fn html_image_decode_rejects_old_document_request_on_document_open() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-decode-document-open.test/page.html");

    vm.eval(
        r#"
(() => {
  const image = new Image();
  image.src = "/images/green.png?decode-document-open";
  globalThis.__lmImageDecodeReplacement = "pending";
  image.decode().then(
    () => { globalThis.__lmImageDecodeReplacement = "resolved"; },
    error => {
      globalThis.__lmImageDecodeReplacement =
        `rejected:${error && error.name}:${error instanceof DOMException}`;
    }
  );
})()
"#,
    )
    .expect("image decode request should register");

    let original_owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test(),
        vec![(
            original_owner,
            crate::native_bridge::WindowExecutionContextOwner::Frame(
                original_owner.local_window_id,
            ),
        )],
        "decode request must bind its element and Promise realm before resource completion"
    );

    vm.eval("document.open(); document.write('<p>replacement</p>'); document.close();")
        .expect("main document replacement should evaluate");

    assert!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test()
            .is_empty(),
        "document replacement must actively retire the old element-owned decode request"
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("retired decode rejection task should run");
    assert_eq!(
        vm.eval_without_microtask_checkpoint_for_test("globalThis.__lmImageDecodeReplacement")
            .expect("decode replacement result should evaluate"),
        "rejected:EncodingError:true"
    );

    let _ = drain_canvas_image_load_event_tasks(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("globalThis.__lmImageDecodeReplacement")
            .expect("retired decode result should remain stable"),
        "rejected:EncodingError:true",
        "old resource completion must not settle against the replacement document"
    );
}

#[tokio::test]
async fn html_image_decode_keeps_child_element_owner_separate_from_parent_relevant_realm() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://image-decode-cross-realm.test/page.html",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  const frame = document.createElement("iframe");
  frame.id = "decode-owner-frame";
  frame.srcdoc = "<body><p>original</p></body>";
  (document.body || document.documentElement || document).appendChild(frame);
})()
"#,
    )
    .expect("child frame should be created");
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("initial child document should be ready");

    let (child_handle, child_owner) = {
        let host = vm._context_host.borrow();
        let child_handle = host
            .child_browsing_context_handles_in_document_order()
            .into_iter()
            .next()
            .expect("child frame handle");
        let child_owner = host
            .current_child_document_task_owner(child_handle)
            .expect("child document owner");
        (child_handle, child_owner)
    };
    let main_owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");

    vm.eval(
        r#"
(() => {
  const frame = document.getElementById("decode-owner-frame");
  const image = document.createElement("img");
  image.src = "/images/green.png?decode-cross-realm";
  frame.contentDocument.body.appendChild(image);
  if (image.ownerDocument !== frame.contentDocument ||
      Object.getPrototypeOf(image) !== HTMLImageElement.prototype) {
    throw new Error("adoption must separate the node document from the image realm");
  }
  const promise = HTMLImageElement.prototype.decode.call(image);
  globalThis.__lmCrossRealmDecode = {
    promiseUsesParentPrototype: Object.getPrototypeOf(promise) === Promise.prototype,
    outcome: "pending"
  };
  promise.then(
    () => { globalThis.__lmCrossRealmDecode.outcome = "resolved"; },
    error => {
      globalThis.__lmCrossRealmDecode.outcome =
        `rejected:${error && error.name}:${error instanceof DOMException}`;
    }
  );
})()
"#,
    )
    .expect("cross-realm image decode request should register");

    assert_eq!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test(),
        vec![(
            child_owner,
            crate::native_bridge::WindowExecutionContextOwner::Frame(main_owner.local_window_id),
        )],
        "element document ownership and Promise relevant realm must remain independent"
    );

    vm.eval(
        r#"
document.getElementById("decode-owner-frame").srcdoc = "<body><p>replacement</p></body>";
"#,
    )
    .expect("child replacement should enqueue");
    run_page_realm_prerequisite_then_expected_child_frame_semantic_turn(
        &mut vm,
        &loader,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "child replacement must retire the old image decode owner",
    )
    .await;

    assert!(
        vm._context_host
            .borrow()
            .pending_image_decode_request_owners_for_test()
            .is_empty(),
        "child owner transaction must retire the old element-owned request"
    );
    assert_eq!(
        vm.eval(
            "`${globalThis.__lmCrossRealmDecode.promiseUsesParentPrototype}|${globalThis.__lmCrossRealmDecode.outcome}`",
        )
        .expect("cross-realm decode result should evaluate"),
        "true|pending",
        "owner retirement must not run user Promise reactions inline in the navigation turn"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("stale child image event should retire"),
        "the previously queued image event must retire before the decode rejection"
    );
    assert_eq!(
        vm.eval("globalThis.__lmCrossRealmDecode.outcome").unwrap(),
        "pending",
        "the stale image event must not settle the decode"
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .expect("the ready page tasks should deliver the decode rejection");
    assert_eq!(
        vm.eval("globalThis.__lmCrossRealmDecode.outcome")
            .expect("cross-realm decode rejection should evaluate"),
        "rejected:EncodingError:true",
        "retirement must reject in the still-live parent relevant realm"
    );

    assert_ne!(
        vm._context_host
            .borrow()
            .current_child_document_task_owner(child_handle),
        Some(child_owner),
        "test must observe a real child document replacement"
    );
    assert_eq!(
        vm.eval("globalThis.__lmCrossRealmDecode.outcome")
            .expect("cross-realm decode result should remain stable"),
        "rejected:EncodingError:true"
    );
}

#[tokio::test]
async fn html_image_lazy_detached_sources_wait_until_inserted() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-lazy-detached.test/page.html");

    let before_insert = vm
        .eval(
            r#"
(() => {
  const empty = new Image();
  const srcset = new Image();
  globalThis.__lmLazyImageEvents = { empty, srcset, events: [] };

  empty.src = '';
  empty.loading = 'lazy';
  empty.onload = () => globalThis.__lmLazyImageEvents.events.push('empty-load');
  empty.onerror = () => globalThis.__lmLazyImageEvents.events.push('empty-error');

  srcset.src = '';
  srcset.srcset = '/images/green.png';
  srcset.loading = 'lazy';
  srcset.onload = () => globalThis.__lmLazyImageEvents.events.push('srcset-load');
  srcset.onerror = () => globalThis.__lmLazyImageEvents.events.push('srcset-error');

  return globalThis.__lmLazyImageEvents.events.join(',');
})()
"#,
        )
        .expect("lazy detached image setup should evaluate");

    assert_eq!(before_insert, "");

    let _ = drain_canvas_image_load_event_tasks(&mut vm, &loader).await;

    let after_detached_drain = vm
        .eval("globalThis.__lmLazyImageEvents.events.join(',')")
        .expect("lazy detached image state should be readable");

    assert_eq!(after_detached_drain, "");

    vm.eval(
        r#"
(() => {
  const { empty, srcset } = globalThis.__lmLazyImageEvents;
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  document.documentElement.appendChild(empty);
  document.documentElement.appendChild(srcset);
})()
"#,
    )
    .expect("lazy images should append");

    assert!(
        vm.refresh_layout_snapshot_for_test(moli_layout::LayoutViewport::new(800, 600, 1.0,))
            .expect("inserted lazy-image layout refresh should succeed")
    );
    vm.perform_owner_lane_task_microtask_checkpoints()
        .expect("layout task should finish its image-update microtask checkpoint");
    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "inserted lazy image events should dispatch"
    );

    let after_insert = vm
        .eval("globalThis.__lmLazyImageEvents.events.join(',')")
        .expect("inserted lazy image events should be readable");

    assert_eq!(after_insert, "empty-error,srcset-load");
}

#[tokio::test]
async fn html_image_disconnected_lazy_defers_while_auto_and_eager_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://image-disconnected-lazy.test/page.html");

    vm.eval(
        r#"
(() => {
  globalThis.__lmDisconnectedLazy = [];
  x = new Image();
  x.loading = 'auto';
  x.onload = () => globalThis.__lmDisconnectedLazy.push('auto-load');
  x.onerror = () => globalThis.__lmDisconnectedLazy.push('auto-error');
  x.src = 'resources/image.png?auto';

  x = new Image();
  x.loading = 'eager';
  x.onload = () => globalThis.__lmDisconnectedLazy.push('eager-load');
  x.onerror = () => globalThis.__lmDisconnectedLazy.push('eager-error');
  x.src = 'resources/image.png?eager';

  x = new Image();
  x.loading = 'lazy';
  x.onload = () => globalThis.__lmDisconnectedLazy.push('lazy-load');
  x.onerror = () => globalThis.__lmDisconnectedLazy.push('lazy-error');
  x.src = 'resources/image.png?lazy';
})()
"#,
    )
    .expect("disconnected image setup should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "disconnected image events should drain"
    );

    let result = vm
        .eval("globalThis.__lmDisconnectedLazy.join(',')")
        .expect("disconnected image event state should be readable");

    assert_eq!(result, "auto-load,eager-load");
}

#[tokio::test]
async fn html_image_below_viewport_lazy_waits_until_scroll_reveal() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-lazy-scroll.test/page.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML = `
    <img id="top" loading="lazy" src="resources/image.png?top">
    <div style="height:3000px"></div>
    <img id="below" loading="lazy" src="resources/image.png?below">`;
  globalThis.__lmLazyScrollEvents = [];
  const topImage = document.getElementById('top');
  const belowImage = document.getElementById('below');
  topImage.onload = () => globalThis.__lmLazyScrollEvents.push('top-load:' + topImage.complete);
  belowImage.onload = () => globalThis.__lmLazyScrollEvents.push('below-load:' + belowImage.complete);
})()
"#,
    )
    .expect("lazy scroll setup should evaluate");

    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        0,
        "lazy requests wait for a real layout sample"
    );
    assert!(
        vm.refresh_layout_snapshot_for_test(moli_layout::LayoutViewport::new(800, 600, 1.0,))
            .expect("initial lazy-image layout refresh should succeed")
    );
    vm.perform_owner_lane_task_microtask_checkpoints()
        .expect("layout task should finish its image-update microtask checkpoint");
    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "the near-viewport lazy image should be admitted"
    );

    let after_load = vm
        .eval("globalThis.__lmLazyScrollEvents.join('|')")
        .expect("lazy scroll state after load should be readable");

    assert_eq!(after_load, "top-load:true");

    vm.eval("document.getElementById('below').scrollIntoView()")
        .expect("scrollIntoView should reveal lazy image");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "live scroll offsets should reveal the far lazy image from the latest snapshot"
    );

    let after_scroll = vm
        .eval("globalThis.__lmLazyScrollEvents.join('|')")
        .expect("lazy scroll state after reveal should be readable");

    assert_eq!(after_scroll, "top-load:true|below-load:true");
}

#[tokio::test]
async fn lazy_image_reveal_includes_shadow_trees_and_preserves_admission_order() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-lazy-shadow.test/");
    vm.eval(
        r#"
        if (!document.documentElement) document.appendChild(document.createElement('html'));
        if (!document.body) document.documentElement.appendChild(document.createElement('body'));
        document.body.innerHTML = '<div id="host"></div>';
        globalThis.loads = [];
        "#,
    )
    .unwrap();
    let viewport = moli_layout::LayoutViewport::new(800, 600, 1.0);
    // Materialize the tag index before adding any images.
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    vm.eval(
        r#"
        (() => {
            const shadow = document.getElementById('host').attachShadow({ mode: 'closed' });
            const image = (name) => {
                const img = new Image(10, 10);
                img.loading = 'lazy';
                img.onload = () => loads.push(name);
                img.src = 'resources/image.png?' + name;
                return img;
            };
            const first = image('shadow');
            const second = image('light');
            const removed = image('removed');
            document.body.prepend(second);
            shadow.append(first, removed);
            removed.remove();
        })();
        "#,
    )
    .unwrap();
    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        0
    );
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    drain_canvas_image_load_event_tasks(&mut vm, &loader).await;
    assert_eq!(vm.eval("loads.join(',')").unwrap(), "shadow,light");
}

#[tokio::test]
async fn html_image_loading_change_to_eager_reveals_deferred_lazy_image() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-lazy-eager.test/page.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML = `
    <div style="height:3000px"></div>
    <img id="below" loading="lazy" src="resources/image.png?below-eager">`;
  globalThis.__lmLazyEagerEvents = [];
  const belowImage = document.getElementById('below');
  belowImage.onload = () => globalThis.__lmLazyEagerEvents.push('load:' + belowImage.complete);
})()
"#,
    )
    .expect("lazy eager setup should evaluate");

    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        0,
        "the lazy image should not start before a layout sample"
    );
    assert!(
        vm.refresh_layout_snapshot_for_test(moli_layout::LayoutViewport::new(800, 600, 1.0,))
            .expect("far lazy-image layout refresh should succeed")
    );
    assert_eq!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await,
        0,
        "a real far-below fragment must remain deferred"
    );

    let after_load = vm
        .eval("globalThis.__lmLazyEagerEvents.join('|')")
        .expect("lazy eager state after load should be readable");

    assert_eq!(after_load, "");

    vm.eval("document.getElementById('below').loading = 'eager'")
        .expect("loading eager mutation should evaluate");

    assert!(
        drain_canvas_image_load_event_tasks(&mut vm, &loader).await > 0,
        "changing loading to eager should start the exact request"
    );

    let after_eager = vm
        .eval("globalThis.__lmLazyEagerEvents.join('|')")
        .expect("lazy eager state after mutation should be readable");

    assert_eq!(after_eager, "load:true");
}

#[tokio::test]
async fn html_image_lifecycle_dispatch_uses_error_event_for_non_image_data_source() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://image-load-order.test/");

    let before_load = vm
        .eval(
            r#"
(() => {
  const img = document.createElement('img');
  (document.body || document.documentElement || document).appendChild(img);
  globalThis.__lmBrokenImageEvents = [];
  img.onload = () => { globalThis.__lmBrokenImageEvents.push('load:' + img.complete); };
  img.onerror = () => { globalThis.__lmBrokenImageEvents.push('error:' + img.complete); };
  img.src = 'data:text/plain,not-an-image';
  return img.complete;
})()
"#,
        )
        .expect("broken image setup should evaluate");

    assert_eq!(before_load, "false");

    run_one_canvas_image_load_event_task(&mut vm, &loader).await;

    let after_load = vm
        .eval("globalThis.__lmBrokenImageEvents.join('|')")
        .expect("broken image events should be readable");

    assert_eq!(after_load, "error:true");
}

#[tokio::test]
async fn html_image_invalid_data_source_dispatches_plain_error_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://image-load-order.test/html/semantics/embedded-content/the-img-element/",
    );

    let before_load = vm
        .eval(
            r#"
(() => {
  const img = document.createElement('img');
  (document.body || document.documentElement || document).appendChild(img);
  globalThis.__lmMissingImageEvents = [];
  img.onload = () => { globalThis.__lmMissingImageEvents.push('load:' + img.complete); };
  img.onerror = (event) => {
    globalThis.__lmMissingImageEvents.push([
      event.type,
      img.complete,
      event instanceof Event,
      event instanceof Error,
      event instanceof DOMException
    ].join(':'));
  };
  img.src = 'data:text/plain,not-an-image';
  return img.complete;
})()
"#,
        )
        .expect("missing image setup should evaluate");

    assert_eq!(before_load, "false");

    run_one_canvas_image_load_event_task(&mut vm, &loader).await;

    let after_load = vm
        .eval("globalThis.__lmMissingImageEvents.join('|')")
        .expect("missing image events should be readable");

    assert_eq!(after_load, "error:true:true:false:false");
}

#[test]
fn detached_html_image_src_does_not_synchronously_dispatch_load() {
    let mut vm = new_storage_test_vm("https://image-load-order.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const img = new Image();
  let hits = 0;
  img.onload = () => { hits += 1; };
  img.src = 'https://metrics.example/pixel.gif';
  return String(hits);
})()
"#,
        )
        .expect("detached image setup should evaluate");

    assert_eq!(result, "0");
}

async fn spawn_gated_image_csp_child_document_server() -> (
    String,
    tokio::sync::oneshot::Receiver<String>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind gated child document resource server");
    let addr = listener
        .local_addr()
        .expect("gated child document resource server addr");
    let (request_tx, request_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (mut stream, _) = listener
            .accept()
            .await
            .expect("accept gated child document resource request");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let read = stream
                .read(&mut buffer)
                .await
                .expect("read gated child document resource request");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let _ = request_tx.send(String::from_utf8_lossy(&request).into_owned());
        let _ = release_rx.await;
        let body = "<!doctype html><p>child document</p>";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
    });
    (
        format!("http://{addr}/child.html"),
        request_rx,
        release_tx,
        server,
    )
}

#[test]
fn negative_image_data_reads_preserve_destination_positions_at_the_bitmap_edge() {
    let mut vm = new_parsed_test_vm(
        "https://canvas-negative-read-clipping.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
    canvas.width = canvas.height = 2;
    const ctx = canvas.getContext('2d');
    const data = ctx.createImageData(2, 2);
    [1, 2, 3, 4].forEach((v, i) => data.data.set([v, 0, 0, 255], i * 4));
    ctx.putImageData(data, 0, 0);
    const read = ctx.getImageData(2, 2, -3, -3);
    if (read.width !== 3 || read.height !== 3) return 'dimensions';
    const red = read.data.filter((_, i) => i % 4 === 0);
    const alpha = read.data.filter((_, i) => i % 4 === 3);
    if (red.join() !== '0,0,0,0,1,2,0,3,4') return 'order: ' + red;
    if (alpha.join() !== '0,0,0,0,255,255,0,255,255') return 'padding: ' + alpha;
  }
  return 'ok';
})()
"#,
        )
        .expect("preserve pixel order when negative read extents cross the bitmap edge");
    assert_eq!(result, "ok");
}

#[test]
fn draw_image_self_copy_uses_the_pre_draw_pixels_in_both_directions() {
    let mut vm = new_storage_html_test_vm("https://canvas-self-copy.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            for(const canvas of [document.createElement('canvas'), new OffscreenCanvas(6,1)]) {
                canvas.width=6; canvas.height=1;
                const c=canvas.getContext('2d');
                for(const dir of [1,-1]) {
                    const original=c.createImageData(6,1);
                    for(let i=0;i<6;i++) original.data.set([10+i,0,0,255],4*i);
                    c.putImageData(original,0,0);
                    c.drawImage(canvas,dir>0?0:1,0,5,1,dir>0?1:0,0,5,1);
                    const row=c.getImageData(0,0,6,1).data;
                    const values=[0,4,8,12,16,20].map(i=>row[i]).join();
                    if(values !== (dir>0?'10,10,11,12,13,14':'11,12,13,14,15,15')) return values;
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
fn canvas_gradient_add_color_stop_distinguishes_conversion_range_and_syntax_errors() {
    let mut vm = new_storage_html_test_vm("https://gradient-stop-validation.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const ctx = document.createElement('canvas').getContext('2d');
            for (const gradient of [ctx.createLinearGradient(0, 0, 1, 1),
                                    ctx.createRadialGradient(0, 0, 1, 1, 1, 2)]) {
                const calls = [];
                const badColor = {toString() { calls.push('color'); return 'red extra'; }};
                for (const [offset, color, expected] of [
                    [NaN, badColor, 'TypeError'], [Infinity, badColor, 'TypeError'],
                    [-1, badColor, 'IndexSizeError'], [2, 'invalid', 'IndexSizeError'],
                    [0.5, badColor, 'SyntaxError'], [0, 'var(--red)', 'SyntaxError'],
                    [1, 'rgb(', 'SyntaxError']
                ]) {
                    try { gradient.addColorStop(offset, color); return 'missing ' + expected; }
                    catch (error) { if (error.name !== expected) return error.name; }
                }
                if (calls.length !== 2) return 'color conversion count';
                for (const color of ['red', 'currentColor', 'rgb(1 2 3 / 50%)', '#ff00ff80']) {
                    gradient.addColorStop(0, color);
                    gradient.addColorStop(1, color);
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
fn both_canvas_contexts_use_exact_composite_operation_keywords() {
    let mut vm = new_parsed_test_vm("https://elements.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const canvas of [document.createElement("canvas"), new OffscreenCanvas(2, 2)]) {
            const ctx = canvas.getContext("2d");
            for (const token of ["source-in", "color-burn", "plus-lighter", "clear", "xor"]) {
                ctx.globalCompositeOperation = token;
                if (ctx.globalCompositeOperation !== token) return "rejected " + token;
            }
            for (const invalid of ["Source-In", " screen", "overlay ", "darker", "", "highlight"]) {
                ctx.globalCompositeOperation = invalid;
                if (ctx.globalCompositeOperation !== "xor") return "accepted " + invalid;
            }
        }
        return "ok";
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn draw_image_composites_the_entire_source_with_global_alpha() {
    let mut vm = new_storage_html_test_vm("https://canvas-draw-image-operators.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const ctx = (w) => {
                const canvas = document.createElement('canvas');
                canvas.width = w;
                canvas.height = 1;
                return canvas.getContext('2d');
            };
            const source = ctx(1);
            source.fillStyle = 'red';
            source.fillRect(0, 0, 1, 1);
            const target = ctx(3);
            const pixels = () => Array.from(target.getImageData(0, 0, 3, 1).data).join();
            target.fillStyle = 'blue';
            target.fillRect(0, 0, 3, 1);
            target.globalCompositeOperation = 'copy';
            target.drawImage(source.canvas, 1, 0);
            const copy = pixels();
            target.globalCompositeOperation = 'destination-out';
            target.drawImage(source.canvas, 1, 0);
            const out = pixels();
            target.globalCompositeOperation = 'source-over';
            target.globalAlpha = 0.5;
            target.drawImage(source.canvas, 0, 0, 3, 1);
            const half = pixels();
            target.globalCompositeOperation = 'destination-in';
            target.globalAlpha = 1;
            target.drawImage(source.canvas, 7, 0);
            const offscreen = pixels();
            const clear = Array(12).fill(0).join();
            if (copy !== '0,0,0,0,255,0,0,255,0,0,0,0') return 'copy ' + copy;
            if (out !== clear) return 'destination-out ' + out;
            if (half !== '255,0,0,128,255,0,0,128,255,0,0,128') return 'alpha ' + half;
            if (offscreen !== clear) return 'destination-in ' + offscreen;
            return 'ok';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn canvas_context_owner_accessors_follow_native_2d_context_identity() {
    let mut vm = new_storage_html_test_vm("https://canvas-2d-owner-property.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
                const ctx = canvas.getContext('2d');
                const d = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ctx), 'canvas');
                if (!d || d.set || !d.enumerable || !d.configurable || Object.hasOwn(ctx, 'canvas')) {
                    return 'descriptor';
                }
                if (Reflect.set(ctx, 'canvas', null) || ctx.canvas !== canvas) return 'writable';
                try { d.get.call({}); return 'brand'; }
                catch (e) { if (!(e instanceof TypeError)) return e.name; }
                Object.defineProperty(ctx, 'canvas', {value: null, configurable: true});
                if (d.get.call(ctx) !== canvas || canvas.getContext('2d') !== ctx) return 'identity';
                delete ctx.canvas;
                if (ctx.canvas !== canvas) return 'owner';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn create_image_data_resolves_the_source_overload_only_for_one_argument() {
    let mut vm = new_storage_html_test_vm("https://image-data-overload.test/");
    let result = vm.eval(r##"
        (() => {
            for (const canvas of [document.createElement('canvas'), new OffscreenCanvas(2, 2)]) {
              const ctx = canvas.getContext('2d');
              const source = new ImageData(2, 3);
              source.data[0] = 123;
              let conversions = 0;
              source.valueOf = () => { conversions++; return 4; };
              const blank = ctx.createImageData(source);
              if (blank.width !== 2 || blank.height !== 3 || blank.data[0] || conversions) return 'copy';
              const sized = ctx.createImageData(source, 1);
              if (sized.width !== 4 || sized.height !== 1 || conversions !== 1) return 'dimensions';
              try {
                ctx.createImageData({ valueOf() { conversions++; return 2; } });
                return 'accepted';
              } catch (e) {
                if (!(e instanceof TypeError) || conversions !== 1) return 'conversion';
              }
              if (ctx.createImageData.length !== 1) return 'length';
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "webgl")]
#[test]
#[ignore = "requires a working graphics driver"]
fn native_webgl_color_spaces_match_the_srgb_pixel_pipeline() {
    let mut vm = new_storage_html_test_vm("https://webgl-srgb.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const source = new OffscreenCanvas(1, 1).getContext("2d");
    source.fillStyle = "red";
    source.fillRect(0, 0, 1, 1);
    for (const kind of ["webgl", "webgl2"]) {
        const gl = new OffscreenCanvas(1, 1).getContext(kind);
        gl.clearColor(0, 1, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.drawingBufferColorSpace = "display-p3";
        const pixels = new Uint8Array(4);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
        if (gl.drawingBufferColorSpace !== "srgb" || pixels.join() !== "0,255,0,255")
            return kind + " drawing buffer";
        gl.unpackColorSpace = "display-p3";
        const texture = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, texture);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, source.canvas);
        gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
        if (gl.unpackColorSpace !== "srgb" || pixels.join() !== "255,0,0,255" || gl.getError())
            return kind + " texture upload";
    }
    return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "webgl")]
#[test]
#[ignore = "requires a working graphics driver"]
fn webgl_image_bitmap_upload_ignores_flip_and_premultiply_without_changing_unpack_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://webgl-bitmap.test/");
    vm.eval(
        r#"
        globalThis.uploads = [];
        (async () => {
            const data = new ImageData(new Uint8ClampedArray([255,0,0,128, 0,255,0,255]), 1, 2);
            const bitmap = await createImageBitmap(data, {premultiplyAlpha: "none"});
            for (const kind of ["webgl", "webgl2"]) {
                const gl = new OffscreenCanvas(1, 2).getContext(kind);
                const texture = gl.createTexture();
                gl.bindTexture(gl.TEXTURE_2D, texture);
                gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
                gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
                if (kind === "webgl2") {
                    gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 1, 2);
                    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, bitmap);
                } else {
                    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, bitmap);
                }
                gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
                gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
                const read = () => {
                    const pixels = new Uint8Array(8);
                    gl.readPixels(0, 0, 1, 2, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
                    return [...pixels];
                };
                const fromBitmap = read();
                gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, data);
                uploads.push([fromBitmap, read(), gl.getError()]);
            }
        })()
        "#,
    )
    .unwrap();
    let expected = "[[255,0,0,128,0,255,0,255],[0,255,0,255,128,0,0,128],0]";
    assert_eq!(
        vm.eval("JSON.stringify(uploads)").unwrap(),
        format!("[{expected},{expected}]")
    );
}

#[cfg(feature = "webgl")]
#[test]
#[ignore = "requires a working graphics driver"]
fn webgl_collects_unbound_objects_but_preserves_gl_references() {
    let mut vm = new_storage_page_task_executor_test_vm("https://webgl-gc.test/");
    let collect = |vm: &mut crate::runtime::PageVmTaskExecutorTestHarness| {
        vm.renderer_document_isolate
            .clone()
            .with_entered_renderer_document_isolate(|isolate| {
                isolate.clear_kept_objects();
                isolate.low_memory_notification();
                Ok(())
            })
            .unwrap();
    };
    vm.eval(
        r#"
        globalThis.gl = new OffscreenCanvas(2, 2).getContext("webgl2");
        (() => {
          const unused = gl.createBuffer();
          unused.context = gl;
          globalThis.weakUnused = new WeakRef(unused);
          const bound = gl.createBuffer();
          bound.tag = 42;
          gl.bindBuffer(gl.ARRAY_BUFFER, bound);
          globalThis.weakBound = new WeakRef(bound);
          const texture = gl.createTexture();
          gl.bindTexture(gl.TEXTURE_2D, texture);
          gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 2, 2);
          gl.bindTexture(gl.TEXTURE_2D, null);
          globalThis.fbo = gl.createFramebuffer();
          gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
          gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
          gl.bindFramebuffer(gl.FRAMEBUFFER, null);
          globalThis.weakTexture = new WeakRef(texture);
        })()
        "#,
    )
    .unwrap();
    collect(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
        gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
        !weakUnused.deref() && weakBound.deref()?.tag === 42 &&
          weakBound.deref() === gl.getParameter(gl.ARRAY_BUFFER_BINDING) &&
          !!weakTexture.deref() &&
          weakTexture.deref() === gl.getFramebufferAttachmentParameter(
            gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME) &&
          gl.getError() === gl.NO_ERROR
    "#
        )
        .unwrap(),
        "true"
    );
    vm.eval("gl.bindBuffer(gl.ARRAY_BUFFER, null); gl.deleteFramebuffer(fbo); fbo = null;")
        .unwrap();
    collect(&mut vm);
    assert_eq!(
        vm.eval("!weakTexture.deref() && !weakBound.deref() && gl.getError() === gl.NO_ERROR")
            .unwrap(),
        "true"
    );
}

#[test]
fn canvas_pattern_matrix_arguments_observe_dictionary_order_and_alias_validation() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const canvas = document.createElement('canvas');
            canvas.width = 2; canvas.height = 1;
            const ctx = canvas.getContext('2d');
            const pattern = ctx.createPattern(canvas, 'repeat');
            const order = [];
            const dictionary = {};
            for (const name of ['f', 'm11', 'a', 'd']) {
                Object.defineProperty(dictionary, name, {get() {
                    order.push(name);
                    return name === 'm11' ? 2 : 1;
                }});
            }
            try { pattern.setTransform(dictionary); return false; }
            catch (e) { if (!(e instanceof TypeError)) return false; }
            pattern.setTransform();
            pattern.setTransform(null);
            pattern.setTransform({a: NaN, m11: NaN});
            pattern.setTransform({a: 2, m11: 2, m42: 3});
            return order.join() === 'a,d,f,m11';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn text_metrics_snapshot_getters_accept_detached_prototypes_and_reject_proxies() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm
        .eval(
            r#"(() => {
                const ctx = document.createElement('canvas').getContext('2d');
                const wide = ctx.measureText('Hello World');
                const empty = ctx.measureText('');
                if (!(wide.width > empty.width)) return 'width';
                const keys = ['width', 'actualBoundingBoxAscent', 'actualBoundingBoxDescent'];
                const expected = keys.map(key => wide[key]);
                ctx.font = '48px serif';
                Object.setPrototypeOf(wide, null);
                let traps = 0;
                const proxy = new Proxy(wide, {
                    get() { traps++; },
                    getPrototypeOf() { traps++; }
                });
                for (const [i, key] of keys.entries()) {
                    const getter = Object.getOwnPropertyDescriptor(TextMetrics.prototype, key).get;
                    if (getter.call(wide) !== expected[i] || getter.call(empty) !== empty[key])
                        return key;
                    try { getter.call(proxy); return 'accepted proxy'; }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
                return traps === 0 ? 'ok' : 'ran a trap';
            })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn lazy_image_intersection_includes_hidden_boxes_but_requires_a_box() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://image-lazy-visibility.test/");
    vm.eval(
        r#"
        if (!document.documentElement) document.appendChild(document.createElement('html'));
        if (!document.body) document.documentElement.appendChild(document.createElement('body'));
        document.body.innerHTML = '<div id="hidden" style="visibility:hidden"></div>';
        globalThis.loads = [];
        for (const name of ['direct', 'inherited', 'none', 'far']) {
            const img = new Image(16, 16);
            img.loading = 'lazy';
            if (name === 'direct') img.style.visibility = 'hidden';
            if (name === 'none') img.style.display = 'none';
            if (name === 'far') img.style.cssText = 'position:absolute; top:5000px; visibility:hidden';
            img.onload = () => loads.push(name);
            img.src = 'resources/image.png?' + name;
            const parent = name === 'inherited' ? document.getElementById('hidden') : document.body;
            parent.append(img);
        }
        "#,
    ).unwrap();
    let viewport = moli_layout::LayoutViewport::new(800, 600, 1.0);
    assert!(vm.refresh_layout_snapshot_for_test(viewport).unwrap());
    vm.perform_owner_lane_task_microtask_checkpoints().unwrap();
    drain_canvas_image_load_event_tasks(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("loads.sort().join(',')").unwrap(),
        "direct,inherited"
    );
}

#[test]
fn canvas_compositing_uses_internal_state_without_public_getters() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-compositing.test/");
    vm.eval("globalThis.context=new OffscreenCanvas(4,4).getContext('2d');context.fillStyle='red';context.fillRect(0,0,4,4);").unwrap();
    assert_eq!(vm.eval(r#"(() => {
        Object.setPrototypeOf(context, null);
        const prototype=OffscreenCanvasRenderingContext2D.prototype;
        Object.getOwnPropertyDescriptor(prototype,'globalCompositeOperation').set.call(context,'copy');
        Object.getOwnPropertyDescriptor(prototype,'globalAlpha').set.call(context,0);
        Object.defineProperty(context,'globalCompositeOperation',{get(){throw Error('public operator getter');}});
        prototype.strokeRect.call(context,0,0,2,2);
        return Array.from(prototype.getImageData.call(context, 3,3,1,1).data).join()==='0,0,0,0';
    })()"#).unwrap(),"true");
}

#[tokio::test(flavor = "current_thread")]
async fn canvas_to_blob_validates_arguments_and_exports_a_snapshot() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://canvas-export.test/", &loader);
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(include_str!("browser_api/canvas_to_blob.js"))
        .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "typeof __canvasToBlobResults === 'object'",
        "true",
        "canvas export callbacks should finish",
    )
    .await;
    assert_eq!(
        vm.eval("JSON.stringify(__canvasToBlobResults.rows.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn display_p3_bitmap_survives_a_canvas_round_trip() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://bitmap-colors.test/", &loader);
    vm.eval(r#"
        globalThis.bitmapColor = 'pending';
        (async () => {
            const bytes = new Uint8ClampedArray([255, 0, 0, 255]);
            const bitmap = await createImageBitmap(new ImageData(bytes, 1, 1, {colorSpace: 'display-p3'}));
            try {
                const canvas = document.createElement('canvas');
                canvas.width = canvas.height = 1;
                const ctx = canvas.getContext('2d', {colorType: 'float16'});
                ctx.drawImage(bitmap, 0, 0);
                const pixel = ctx.getImageData(0, 0, 1, 1, {colorSpace: 'display-p3'});
                return Array.from(pixel.data).every((v, i) => Math.abs(v - bytes[i]) <= 1);
            } finally {
                bitmap.close();
            }
        })().then(value => bitmapColor = String(value), error => bitmapColor = String(error));
    "#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "bitmapColor !== 'pending'",
        "true",
        "bitmap decoding should finish",
    )
    .await;
    assert_eq!(vm.eval("bitmapColor").unwrap(), "true");
}

#[test]
fn webgl_extension_identity_follows_context_and_survives_reentrant_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://webgl-extension-identity.test/");
    let result = vm.eval(r#"(() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const type of ['webgl', 'webgl2']) {
            const gl = child.document.createElement('canvas').getContext(type);
            const other = document.createElement('canvas').getContext(type);
            const get = other.getExtension;
            let nested, conversions = 0;
            const extension = get.call(gl, {toString() {
                conversions++;
                nested = gl.getExtension('WEBGL_LOSE_CONTEXT');
                return 'webgl_lose_context';
            }});
            if (!extension || extension !== nested || extension !== gl.getExtension('WEBGL_lose_context') ||
                conversions !== 1 || !(extension instanceof child.Object)) return type + '/identity';
            if (extension === other.getExtension('WEBGL_lose_context')) return type + '/context';
            try { gl.getExtension({toString() { throw 123; }}); return type + '/conversion'; }
            catch(e) { if (e !== 123) throw e; }
            if (gl.getExtension('not-an-extension') !== null) return type + '/null';
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
